use super::{
    translation_cache::{CacheSettings, TranslationCache},
    translation_engine::{self as engines, Engine, EngineConfig},
    translation_language::TargetLanguage,
};
use sha2::{Digest, Sha256};
use std::{
    io::{self, BufRead, Read},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};

const FRAME: usize = 64 * 1024;
const OUTPUT: usize = 256 * 1024;
pub struct Request {
    pub generation: u64,
    pub text: String,
    pub key: String,
    pub model: String,
    pub endpoint: String,
    pub engine: Engine,
    pub config: EngineConfig,
}
impl Request {
    fn cache_key(&self, translation_only: bool) -> [u8; 32] {
        let mut hash = Sha256::new();
        for part in [
            &self.text,
            &self.key,
            &self.model,
            &self.endpoint,
            self.engine.key(),
            self.config.target_language.key(),
            &self.config.app_id,
            &self.config.region,
            &self.config.source_language,
            &self.config.email,
        ] {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part.as_bytes());
        }
        if translation_only {
            hash.update([1]);
        }
        hash.finalize().into()
    }
    fn cacheable(&self) -> bool {
        !matches!(self.engine, Engine::Baidu | Engine::PublicBaidu)
    }
}
#[derive(Clone)]
pub enum Progress {
    Idle,
    Queued,
    Loading,
    Text(String),
    Done(Result<String, String>),
}
pub type Mailbox = Arc<Mutex<Progress>>;
struct Job {
    request: Request,
    mailbox: Mailbox,
    deadline: Instant,
    reported: Arc<AtomicBool>,
    translation_only: bool,
}
#[derive(Clone)]
struct Active {
    mailbox: Mailbox,
    deadline: Instant,
    reported: Arc<AtomicBool>,
}
#[derive(Default)]
struct State {
    pending: Option<Job>,
    stop: bool,
    active: Vec<Active>,
}
pub struct Pool {
    shared: Arc<(Mutex<State>, Condvar)>,
    cache: Arc<Mutex<TranslationCache>>,
}
impl Default for Pool {
    fn default() -> Self {
        Self::new()
    }
}
impl Pool {
    pub fn new() -> Self {
        let shared = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let cache = Arc::new(Mutex::new(TranslationCache::default()));
        // Exactly two real blocking HTTP workers. Logical cancellation never frees a
        // live HTTP slot; pending work is one replaceable latest request.
        for _ in 0..2 {
            let shared = shared.clone();
            let cache = cache.clone();
            std::thread::spawn(move || loop {
                let job = {
                    let (lock, wake) = &*shared;
                    let mut state = lock.lock().unwrap();
                    while state.pending.is_none() && !state.stop {
                        state = wake.wait(state).unwrap();
                    }
                    if state.stop {
                        return;
                    }
                    let job = state.pending.take().unwrap();
                    state.active.push(Active {
                        mailbox: job.mailbox.clone(),
                        deadline: job.deadline,
                        reported: job.reported.clone(),
                    });
                    job
                };
                {
                    let mut progress = job.mailbox.lock().unwrap();
                    if !job.reported.load(Ordering::Acquire) {
                        *progress = Progress::Loading;
                    }
                }
                let mut full = String::new();
                let mut at = Instant::now();
                let mut bytes = 0;
                let client = if job.request.engine == Engine::Ark {
                    client()
                } else {
                    Err(String::new())
                };
                let result = if job.request.engine != Engine::Ark {
                    if Instant::now() >= job.deadline {
                        Err("翻译请求已超时".into())
                    } else {
                        engines::execute(
                            job.request.engine,
                            &job.request.config,
                            &job.request.text,
                            &job.request.endpoint,
                        )
                    }
                } else {
                    client.as_ref().map_err(Clone::clone).and_then(|client| {
                        send(
                            client,
                            &job.request,
                            job.deadline,
                            job.translation_only,
                            |part| {
                                full.push_str(part);
                                bytes += part.len();
                                if at.elapsed() >= Duration::from_millis(30) || bytes >= 4096 {
                                    let mut progress = job.mailbox.lock().unwrap();
                                    if !job.reported.load(Ordering::Acquire) {
                                        *progress = Progress::Text(full.clone());
                                    }
                                    at = Instant::now();
                                    bytes = 0;
                                }
                            },
                        )
                    })
                };
                if job.request.cacheable() && Instant::now() <= job.deadline {
                    if let Ok(text) = &result {
                        cache.lock().unwrap().insert(
                            job.request.cache_key(job.translation_only),
                            text.clone(),
                            Instant::now(),
                        );
                    }
                }
                if job
                    .reported
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    *job.mailbox.lock().unwrap() =
                        Progress::Done(if Instant::now() > job.deadline {
                            Err("翻译请求超时，请重试".into())
                        } else {
                            result
                        });
                }
                // Runtime destruction can wait for an OS DNS call. Publish the
                // result first, but retain this real worker slot until it ends.
                drop(client);
                let (lock, _) = &*shared;
                lock.lock()
                    .unwrap()
                    .active
                    .retain(|a| !Arc::ptr_eq(&a.reported, &job.reported));
            });
        }
        let watcher = shared.clone();
        std::thread::spawn(move || loop {
            let expired = {
                let (lock, _) = &*watcher;
                let mut state = lock.lock().unwrap();
                if state.stop {
                    return;
                }
                let now = Instant::now();
                let mut expired = state
                    .active
                    .iter()
                    .filter(|a| a.deadline <= now)
                    .cloned()
                    .collect::<Vec<_>>();
                if state.pending.as_ref().is_some_and(|j| j.deadline <= now) {
                    let job = state.pending.take().unwrap();
                    expired.push(Active {
                        mailbox: job.mailbox,
                        deadline: job.deadline,
                        reported: job.reported,
                    });
                }
                expired
            };
            for job in expired {
                if job
                    .reported
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    *job.mailbox.lock().unwrap() =
                        Progress::Done(Err("翻译请求超时或等待槽位超时，请重试".into()));
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        });
        Self { shared, cache }
    }
    pub fn configure_cache(&self, settings: CacheSettings) {
        self.cache
            .lock()
            .unwrap()
            .apply_settings(settings, Instant::now());
    }
    pub fn cached(&self, request: &Request) -> Option<String> {
        self.cached_with_mode(request, false)
    }
    fn cached_with_mode(&self, request: &Request, translation_only: bool) -> Option<String> {
        if request.cacheable() {
            self.cache
                .lock()
                .unwrap()
                .get(&request.cache_key(translation_only), Instant::now())
        } else {
            None
        }
    }
    pub fn submit(&self, request: Request) -> Mailbox {
        self.submit_with_mode(request, false)
    }
    pub fn submit_translation(&self, request: Request) -> Mailbox {
        self.submit_with_mode(request, true)
    }
    fn submit_with_mode(&self, request: Request, translation_only: bool) -> Mailbox {
        if let Some(text) = self.cached_with_mode(&request, translation_only) {
            return Arc::new(Mutex::new(Progress::Done(Ok(text))));
        }
        let mailbox = Arc::new(Mutex::new(Progress::Queued));
        let (lock, wake) = &*self.shared;
        let mut state = lock.lock().unwrap();
        if let Some(replaced) = state.pending.replace(Job {
            request,
            mailbox: mailbox.clone(),
            deadline: Instant::now() + Duration::from_secs(60),
            reported: Arc::new(AtomicBool::new(false)),
            translation_only,
        }) {
            *replaced.mailbox.lock().unwrap() =
                Progress::Done(Err("请求已被较新的操作替换".into()));
        }
        wake.notify_one();
        mailbox
    }
    pub fn cancel_pending(&self) {
        let pending = { self.shared.0.lock().unwrap().pending.take() };
        if let Some(job) = pending {
            job.reported.store(true, Ordering::Release);
            *job.mailbox.lock().unwrap() = Progress::Done(Err("请求已取消".into()));
        }
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        let mut s = lock.lock().unwrap();
        s.stop = true;
        s.pending = None;
        wake.notify_all();
    }
}

pub use super::prompts::{is_single_word as is_word, split_pron};
pub fn prompt(text: &str) -> String {
    if is_word(text) {
        super::prompts::explain_prompt(text)
    } else {
        super::prompts::translate_prompt(text)
    }
}
pub fn prompt_for(text: &str, target: TargetLanguage) -> String {
    if is_word(text) {
        super::prompts::explain_prompt_for(text, target)
    } else {
        super::prompts::translate_prompt_for(text, target)
    }
}
fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(60))
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| "无法建立网络客户端".into())
}
fn send(
    client: &reqwest::blocking::Client,
    r: &Request,
    deadline: Instant,
    translation_only: bool,
    on_chunk: impl FnMut(&str),
) -> Result<String, String> {
    if r.text.trim().is_empty() || r.text.chars().count() > super::protocol::MAX_CHARS {
        return Err("选区为空或超出长度限制".into());
    }
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or("翻译请求已超时")?;
    engines::validate(r.engine, &r.config)?;
    // A request timeout installs the async body's total deadline too. The
    // blocking client's default alone only bounds each individual operation.
    let prompt = if translation_only {
        super::prompts::translate_prompt_for(&r.text, r.config.target_language)
    } else {
        prompt_for(&r.text, r.config.target_language)
    };
    let response=client.post(&r.endpoint).timeout(remaining).bearer_auth(&r.key).json(&serde_json::json!({"model":r.model,"messages":[{"role":"user","content":prompt}],"stream":true,"thinking":{"type":"disabled"}})).send().map_err(|_|"翻译请求失败或超时，请检查网络和 API 设置")?;
    if !response.status().is_success() {
        return Err(format!(
            "翻译服务返回 HTTP {}，请检查 API 设置或稍后重试",
            response.status().as_u16()
        ));
    }
    parse(io::BufReader::new(response), on_chunk)
}
pub fn parse(mut reader: impl BufRead, mut on_chunk: impl FnMut(&str)) -> Result<String, String> {
    let mut full = String::new();
    let mut frame = Vec::new();
    let mut total = 0usize;
    let mut finished = false;
    loop {
        let mut line = Vec::new();
        let n = (&mut reader)
            .take((FRAME + 3) as u64)
            .read_until(b'\n', &mut line)
            .map_err(|_| "读取翻译流失败或超时")?;
        if n > FRAME + 2 {
            return Err("翻译流单行超过64KiB限制".into());
        }
        total += n;
        if total > 4 * 1024 * 1024 {
            return Err("翻译流超过传输上限".into());
        }
        if n == 0 {
            if !frame.is_empty() {
                consume(&frame, &mut full, &mut finished, &mut on_chunk)?;
            }
            break;
        }
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        if line.len() > FRAME {
            return Err("翻译流单行超过64KiB限制".into());
        }
        if line.is_empty() {
            if !frame.is_empty() {
                if consume(&frame, &mut full, &mut finished, &mut on_chunk)? {
                    break;
                }
                frame.clear();
            }
        } else if let Some(data) = line.strip_prefix(b"data:") {
            if frame.len() + data.len() + 1 > FRAME {
                return Err("翻译事件超过64KiB限制".into());
            }
            if !frame.is_empty() {
                frame.push(b'\n');
            }
            frame.extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
        }
    }
    if !finished {
        return Err("翻译流提前中断，请重试".into());
    }
    if full.trim().is_empty() {
        return Err("翻译服务返回空响应".into());
    }
    Ok(full.trim().into())
}
fn consume(
    frame: &[u8],
    full: &mut String,
    finished: &mut bool,
    chunk: &mut impl FnMut(&str),
) -> Result<bool, String> {
    if frame == b"[DONE]" {
        *finished = true;
        return Ok(true);
    }
    let data: serde_json::Value = serde_json::from_slice(frame).map_err(|_| "翻译流格式无效")?;
    if data.get("error").is_some() {
        return Err("翻译服务返回错误，请检查 API 设置".into());
    }
    if let Some(choice) = data.get("choices").and_then(|c| c.get(0)) {
        if let Some(t) = choice.pointer("/delta/content").and_then(|v| v.as_str()) {
            if full.len() + t.len() > OUTPUT {
                return Err("译文超过256KiB限制".into());
            }
            full.push_str(t);
            chunk(t);
        }
        if choice.get("finish_reason").is_some_and(|f| !f.is_null()) {
            if choice.get("finish_reason").and_then(|v| v.as_str()) != Some("stop") {
                return Err("翻译未完整结束，请重试".into());
            }
            *finished = true;
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragmented_utf8_sse_and_finish_are_preserved() {
        let s =
            "data: {\"choices\":[{\"delta\":{\"content\":\"中文😀\"}}]}\r\n\r\ndata: [DONE]\n\n";
        let reader = io::BufReader::with_capacity(1, s.as_bytes());
        let mut seen = String::new();
        assert_eq!(parse(reader, |t| seen.push_str(t)).unwrap(), "中文😀");
        assert_eq!(seen, "中文😀");
    }
    #[test]
    fn partial_content_does_not_turn_disconnect_into_success() {
        assert!(parse(
            io::Cursor::new(b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n"),
            |_| {}
        )
        .is_err());
    }
    #[test]
    fn huge_line_and_aggregate_output_are_bounded() {
        assert!(parse(io::Cursor::new(vec![b'x'; FRAME + 1]), |_| {}).is_err());
        let piece = "a".repeat(32 * 1024);
        let event =
            format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{piece}\"}}}}]}}\n\n");
        let data = event.repeat(9) + "data: [DONE]\n\n";
        assert!(parse(io::Cursor::new(data), |_| {}).is_err());
    }
    #[test]
    fn empty_done_is_not_a_translation() {
        assert!(parse(io::Cursor::new(b"data: [DONE]\n\n"), |_| {}).is_err());
    }
    #[test]
    fn line_boundary_excludes_crlf_and_rejects_one_extra_content_byte() {
        for ending in ["\n", "\r\n"] {
            let comment = format!(":{}{}", "a".repeat(FRAME - 1), ending);
            let valid = comment
                + "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
            assert_eq!(parse(io::Cursor::new(valid), |_| {}).unwrap(), "ok");
        }
        assert!(parse(io::Cursor::new(format!(":{}\n", "a".repeat(FRAME))), |_| {}).is_err());
    }
}

#[cfg(test)]
mod parity_tests {
    use super::*;
    use std::{io::Write, net::TcpListener, sync::atomic::AtomicUsize};
    fn result(mailbox: Mailbox) -> Result<String, String> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            if let Progress::Done(result) = &*mailbox.lock().unwrap() {
                return result.clone();
            }
            assert!(Instant::now() < until, "translation pool did not complete");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    #[test]
    fn real_plain_requests_cache_by_language_and_disabling_clears_results() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/translate", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let seen = requests.clone();
        let server = std::thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let until = Instant::now() + Duration::from_secs(10);
            while seen.load(Ordering::Acquire) < 3 && Instant::now() < until {
                match listener.accept() {
                    Ok((mut socket, _)) => {
                        socket.set_nonblocking(false).unwrap();
                        socket
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let mut reader = io::BufReader::new(socket.try_clone().unwrap());
                        let mut line = String::new();
                        let mut len = 0;
                        loop {
                            line.clear();
                            assert!(
                                reader.read_line(&mut line).unwrap() > 0,
                                "fixture request ended before headers"
                            );
                            if line == "\r\n" {
                                break;
                            }
                            if line.to_lowercase().starts_with("content-length:") {
                                len = line
                                    .split(':')
                                    .nth(1)
                                    .unwrap()
                                    .trim()
                                    .parse::<usize>()
                                    .unwrap();
                            }
                        }
                        let mut bytes = vec![0; len];
                        reader.read_exact(&mut bytes).unwrap();
                        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                        assert_eq!(body["q"], "Public fixture sentence.");
                        assert!(!body.get("messages").is_some());
                        seen.fetch_add(1, Ordering::AcqRel);
                        let body = r#"{"translatedText":"fixture translation"}"#;
                        write!(socket,"HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("{e}"),
                }
            }
        });
        let make = |target| Request {
            generation: 1,
            text: "Public fixture sentence.".into(),
            key: String::new(),
            model: String::new(),
            endpoint: address.clone(),
            engine: Engine::LibreTranslate,
            config: EngineConfig {
                target_language: target,
                base_url: Some(address.clone()),
                ..Default::default()
            },
        };
        let pool = Pool::new();
        assert_eq!(requests.load(Ordering::Acquire), 0);
        assert_eq!(
            result(pool.submit(make(TargetLanguage::Chinese))).unwrap(),
            "fixture translation"
        );
        assert_eq!(
            result(pool.submit(make(TargetLanguage::Chinese))).unwrap(),
            "fixture translation"
        );
        assert_eq!(requests.load(Ordering::Acquire), 1);
        result(pool.submit(make(TargetLanguage::English))).unwrap();
        assert_eq!(requests.load(Ordering::Acquire), 2);
        pool.configure_cache(CacheSettings {
            max_entries: 0,
            ttl_minutes: 30,
        });
        result(pool.submit(make(TargetLanguage::Chinese))).unwrap();
        assert_eq!(requests.load(Ordering::Acquire), 3);
        server.join().unwrap();
        let mut request = make(TargetLanguage::Chinese);
        request.engine = Engine::PublicBaidu;
        assert!(!request.cacheable());
        request.engine = Engine::Baidu;
        assert!(!request.cacheable());
    }
    #[test]
    fn incomplete_finish_never_becomes_a_successful_cached_translation() {
        let stream=b"data: {\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n";
        assert!(parse(io::Cursor::new(stream), |_| {}).is_err());
        assert!(prompt_for("hello", TargetLanguage::Japanese).contains("日文"));
    }
}

//! A single on-demand capture/OCR child, with an in-memory retry image.
use std::{
    io::{self, Read, Write},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
pub mod native;
#[cfg(windows)]
#[path = "windows.rs"]
pub mod native;
pub mod ui;

const CHILD_ARG: &str = "--beek-ocr-worker";
const MAX_PIXELS: usize = 16 * 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(10);
pub const MAX_TEXT: usize = 16 * 1024;

#[cfg(target_os = "macos")]
static DIAGNOSTIC_USED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "macos")]
fn trace_geometry() -> bool {
    std::env::var_os("BEEK_CAPTURE_GEOMETRY").is_some() && !DIAGNOSTIC_USED.load(Ordering::Acquire)
}

#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub display: u32,
}
impl Region {
    fn parse(mut args: impl Iterator<Item = String>) -> Option<Self> {
        let value = Self {
            x: args.next()?.parse().ok()?,
            y: args.next()?.parse().ok()?,
            width: args.next()?.parse().ok()?,
            height: args.next()?.parse().ok()?,
            display: args.next()?.parse().ok()?,
        };
        let valid_origin =
            |coordinate: f64| (i32::MIN as f64..=i32::MAX as f64).contains(&coordinate);
        if !valid_origin(value.x)
            || !valid_origin(value.y)
            || !(1. ..=10_000.).contains(&value.width)
            || !(1. ..=10_000.).contains(&value.height)
        {
            return None;
        }
        #[cfg(windows)]
        if [value.x, value.y, value.width, value.height]
            .iter()
            .any(|coordinate| coordinate.fract() != 0.)
        {
            return None;
        }
        byte_count(value.width.ceil() as u32, value.height.ceil() as u32)?;
        Some(value)
    }
}

pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

fn byte_count(width: u32, height: u32) -> Option<usize> {
    let count = (width as usize).checked_mul(height as usize)?;
    (count > 0 && count <= MAX_PIXELS && width <= 10_000 && height <= 10_000).then_some(count * 4)
}

impl Bitmap {
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        let count = byte_count(width, height).ok_or("选区太大，请缩小范围")?;
        Ok(Self {
            width,
            height,
            pixels: vec![0; count],
        })
    }

    fn write(&self, output: &mut impl Write) -> io::Result<()> {
        output.write_all(&self.width.to_le_bytes())?;
        output.write_all(&self.height.to_le_bytes())?;
        output.write_all(&self.pixels)
    }

    fn read(input: &mut impl Read) -> io::Result<Option<Self>> {
        let mut header = [0; 8];
        input.read_exact(&mut header)?;
        let width = u32::from_le_bytes(header[..4].try_into().unwrap());
        let height = u32::from_le_bytes(header[4..].try_into().unwrap());
        if width == 0 && height == 0 {
            return Ok(None);
        }
        let mut bitmap = Self::new(width, height).map_err(io::Error::other)?;
        input.read_exact(&mut bitmap.pixels)?;
        Ok(Some(bitmap))
    }
}

pub enum Input {
    Region(Region),
    Retry(Arc<Bitmap>),
}

pub struct Outcome {
    pub image: Option<Arc<Bitmap>>,
    pub text: Result<String, String>,
}

pub struct Job {
    pub result: mpsc::Receiver<Outcome>,
    pub captured: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
}

impl Job {
    pub fn start(input: Input) -> Result<Self, String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let stopped = cancel.clone();
        let captured = Arc::new(AtomicBool::new(matches!(&input, Input::Retry(_))));
        let progress = captured.clone();
        let (send, result) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("beek-ocr-supervisor".into())
            .spawn(move || {
                let reply = supervise(input, stopped, progress).unwrap_or_else(|error| Outcome {
                    image: None,
                    text: Err(error),
                });
                let _ = send.send(reply);
            })
            .map_err(|_| "无法启动识别任务")?;
        Ok(Self {
            result,
            cancel,
            captured,
        })
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn supervise(
    input: Input,
    cancel: Arc<AtomicBool>,
    progress: Arc<AtomicBool>,
) -> Result<Outcome, String> {
    let deadline = Instant::now() + DEADLINE;
    let mut command = Command::new(std::env::current_exe().map_err(|_| "无法找到识别助手")?);
    command
        .arg(CHILD_ARG)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(target_os = "macos")]
    if trace_geometry() && !DIAGNOSTIC_USED.swap(true, Ordering::AcqRel) {
        command.stderr(Stdio::inherit());
    } else {
        command.env_remove("BEEK_CAPTURE_GEOMETRY");
    }
    if let Input::Region(r) = &input {
        command.args([
            r.x.to_string(),
            r.y.to_string(),
            r.width.to_string(),
            r.height.to_string(),
            r.display.to_string(),
        ]);
        command.stdin(Stdio::null());
    } else {
        command.stdin(Stdio::piped());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().map_err(|_| "无法启动本机识别助手")?;
    let output = child.stdout.take().expect("piped stdout");
    let echo_image = matches!(&input, Input::Region(_));
    let reader = thread::spawn(move || read_output(output, echo_image, &progress));
    let mut retry_image = None;
    let writer = match input {
        Input::Region(_) => None,
        Input::Retry(image) => {
            let mut sink = child.stdin.take().expect("piped stdin");
            retry_image = Some(image.clone());
            Some(thread::spawn(move || image.write(&mut sink)))
        }
    };
    let failure = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (!status.success()).then_some("本机识别助手已退出"),
            Err(_) => break Some("本机识别助手状态不可用"),
            Ok(None) if cancel.load(Ordering::Acquire) => break Some("已取消识别"),
            Ok(None) if Instant::now() >= deadline => break Some("识别超时"),
            Ok(None) => thread::sleep(Duration::from_millis(25)),
        }
    };
    if failure.is_some() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Some(writer) = writer {
        let _ = writer.join();
    }
    let mut outcome = reader.join().unwrap_or(Outcome {
        image: None,
        text: Err("无法读取本机识别结果".into()),
    });
    if !echo_image {
        outcome.image = retry_image;
    }
    if let Some(failure) = failure {
        outcome.text = Err(failure.into());
    }
    Ok(outcome)
}

fn read_output(mut output: impl Read, echo_image: bool, progress: &AtomicBool) -> Outcome {
    let bitmap = if echo_image {
        Bitmap::read(&mut output)
    } else {
        Ok(None)
    };
    let image = bitmap.ok().flatten().map(Arc::new);
    progress.store(true, Ordering::Release);
    let mut status = [0];
    let text = output
        .read_exact(&mut status)
        .and_then(|_| {
            let mut bytes = Vec::new();
            output.take((MAX_TEXT + 1) as u64).read_to_end(&mut bytes)?;
            if bytes.len() > MAX_TEXT {
                return Err(io::Error::other("oversize"));
            }
            String::from_utf8(bytes).map_err(io::Error::other)
        })
        .map_err(|_| "无法读取本机识别结果".into())
        .and_then(|text| if status[0] == 0 { Ok(text) } else { Err(text) });
    Outcome { image, text }
}

/// Called ahead of the regular entry point so the OCR child never creates UI or reads preferences.
pub fn worker_main() -> bool {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(CHILD_ARG) {
        return false;
    }
    // Also bound the child's lifetime if the supervising process goes away.
    thread::spawn(|| {
        thread::sleep(DEADLINE + Duration::from_secs(2));
        std::process::exit(3);
    });
    // On Windows no stdio lock is taken around capture/OCR, only around the pipe writes.
    let mut out = io::BufWriter::new(io::stdout());
    let result = if let Some(x) = args.next() {
        let bitmap = Region::parse(std::iter::once(x).chain(args))
            .ok_or("选区无效".to_owned())
            .and_then(native::capture);
        match &bitmap {
            Ok(image) => {
                #[cfg(target_os = "macos")]
                if trace_geometry() {
                    eprintln!(
                        "[beek-capture-trace] bitmap={}x{}",
                        image.width, image.height
                    );
                }
                if image.write(&mut out).and_then(|_| out.flush()).is_err() {
                    return true;
                }
            }
            Err(_) => {
                if out.write_all(&[0; 8]).is_err() {
                    return true;
                }
            }
        }
        bitmap.and_then(|image| native::recognize(&image))
    } else {
        Bitmap::read(&mut io::stdin().lock())
            .ok()
            .flatten()
            .ok_or("重试图像不可用".into())
            .and_then(|image| native::recognize(&image))
    };
    #[cfg(target_os = "macos")]
    if trace_geometry() {
        eprintln!(
            "[beek-capture-trace] ocr_lines={:?}",
            result.as_ref().ok().map(|text| text.lines().count())
        );
    }
    let (status, value) = match result {
        Ok(text) if text.trim().is_empty() => (1, "没有识别到文字".into()),
        Ok(text) if text.len() > MAX_TEXT => (1, "识别文字过多，请缩小选区".into()),
        Ok(text) => (0, text),
        Err(error) => (1, error),
    };
    let _ = out.write_all(&[status]);
    let _ = out.write_all(value.as_bytes());
    let _ = out.flush();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_oversized_and_truncated_images() {
        assert!(Bitmap::new(10_000, 10_000).is_err());
        let mut frame = Vec::new();
        frame.extend(100u32.to_le_bytes());
        frame.extend(20u32.to_le_bytes());
        assert!(Bitmap::read(&mut frame.as_slice()).is_err());
    }

    #[test]
    fn retains_complete_frame_when_worker_has_no_ocr_reply() {
        let bitmap = Bitmap::new(4, 3).unwrap();
        let mut frame = Vec::new();
        bitmap.write(&mut frame).unwrap();
        let progress = AtomicBool::new(false);
        let result = read_output(frame.as_slice(), true, &progress);
        assert!(progress.load(Ordering::Acquire));
        assert!(result.text.is_err());
        assert_eq!(result.image.unwrap().pixels.len(), 48);
    }
}

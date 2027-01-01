//! The thread that writes the log files. A line is queued by whoever logs it and written here, so that a disk that is
//! busy for a second holds this thread up and not the window: a write to a file returns late then, and with one lock
//! around the files every thread that logs would wait for it. What has to be in the file before something else
//! happens (a panic, the end of the process, a report) waits for the queue with [`LogWriter::drain`].

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How much may wait for the disk. Lines past it are counted and left out.
const QUEUE_BYTES: usize = 4 << 20;
/// The writing buffer is given back after a batch larger than this.
const KEPT_BYTES: usize = 64 << 10;

/// Where lines go.
pub(crate) trait Target: Write + Send {
    /// Makes what was written safe on the disk.
    fn sync(&mut self);
}

impl Target for std::fs::File {
    fn sync(&mut self) {
        let _ = self.sync_data();
    }
}

/// The always-on log of a tester build (`updater::tester_build`): its folder and the open file.
pub(crate) struct TesterSink {
    pub(crate) folder: PathBuf,
    pub(crate) file: Box<dyn Target>,
    pub(crate) written: u64,
}

#[derive(Default)]
struct Sinks {
    command_line: Option<Box<dyn Target>>,
    debug: Option<Box<dyn Target>>,
    tester: Option<TesterSink>,
}

impl Sinks {
    /// Writes the lines in `out` to every open file and empties it.
    fn write(&mut self, out: &mut Vec<u8>) {
        if out.is_empty() {
            return;
        }
        for file in [&mut self.command_line, &mut self.debug]
            .into_iter()
            .flatten()
        {
            let _ = file.write_all(out);
        }
        if let Some(sink) = &mut self.tester {
            if sink.written + out.len() as u64 > crate::logging::TESTER_FILE_BYTES
                && let Some((file, _)) = crate::logging::new_file(&sink.folder, "gravecord")
            {
                sink.file = Box::new(file);
                sink.written = 0;
            }
            if sink.file.write_all(out).is_ok() {
                sink.written += out.len() as u64;
            }
        }
        out.clear();
        if out.capacity() > KEPT_BYTES {
            *out = Vec::new();
        }
    }

    fn sync(&mut self) {
        for file in [&mut self.command_line, &mut self.debug]
            .into_iter()
            .flatten()
        {
            file.sync();
        }
        if let Some(sink) = &mut self.tester {
            sink.file.sync();
        }
    }
}

/// What the thread does, in the order it was asked for.
pub(crate) enum Step {
    Line(Vec<u8>),
    CommandLine(Box<dyn Target>),
    /// Opens the file of Debug Logging, or closes it.
    Debug(Option<Box<dyn Target>>),
    Tester(Option<TesterSink>),
    Sync,
}

#[derive(Default)]
struct Queue {
    /// The thread runs. Nothing is queued without it.
    running: bool,
    steps: Vec<Step>,
    bytes: usize,
    left_out: u64,
    /// Steps queued and steps done since the start.
    given: u64,
    done: u64,
}

pub(crate) struct LogWriter {
    queue: Mutex<Queue>,
    work: Condvar,
    idle: Condvar,
}

thread_local! {
    /// This is a thread that runs [`LogWriter::run`]: it must not wait for itself.
    static WRITES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the calling thread is the one that writes.
pub(crate) fn on_writer() -> bool {
    WRITES.get()
}

impl LogWriter {
    pub(crate) const fn new() -> Self {
        Self {
            queue: Mutex::new(Queue {
                running: false,
                steps: Vec::new(),
                bytes: 0,
                left_out: 0,
                given: 0,
                done: 0,
            }),
            work: Condvar::new(),
            idle: Condvar::new(),
        }
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the thread if it does not run yet.
    pub(crate) fn start(&'static self) {
        let mut queue = self.queue();
        if !queue.running {
            queue.running = std::thread::Builder::new()
                .name("log-writer".to_owned())
                .stack_size(256 * 1024)
                .spawn(|| self.run())
                .is_ok();
        }
    }

    pub(crate) fn line(&self, line: &[u8]) {
        let mut queue = self.queue();
        if queue.bytes + line.len() > QUEUE_BYTES {
            queue.left_out += 1;
            return;
        }
        queue.bytes += line.len();
        self.give(queue, Step::Line(line.to_vec()));
    }

    pub(crate) fn step(&self, step: Step) {
        self.give(self.queue(), step);
    }

    fn give(&self, mut queue: MutexGuard<'_, Queue>, step: Step) {
        if !queue.running {
            return;
        }
        queue.steps.push(step);
        queue.given += 1;
        drop(queue);
        self.work.notify_one();
    }

    /// Waits until everything queued so far is done, `limit` at most. Whether it is.
    pub(crate) fn drain(&self, limit: Duration) -> bool {
        if on_writer() {
            return false;
        }
        let queue = self.queue();
        let upto = queue.given;
        let (queue, _) = self
            .idle
            .wait_timeout_while(queue, limit, |queue| queue.done < upto)
            .unwrap_or_else(PoisonError::into_inner);
        queue.done >= upto
    }

    fn run(&self) {
        WRITES.set(true);
        let mut sinks = Sinks::default();
        let mut out = Vec::new();
        loop {
            let (steps, left_out) = {
                let mut queue = self
                    .work
                    .wait_while(self.queue(), |queue| queue.steps.is_empty())
                    .unwrap_or_else(PoisonError::into_inner);
                queue.bytes = 0;
                (
                    std::mem::take(&mut queue.steps),
                    std::mem::take(&mut queue.left_out),
                )
            };
            let count = steps.len() as u64;
            for step in steps {
                if let Step::Line(line) = step {
                    out.extend_from_slice(&crate::logging::redacted(&line));
                    continue;
                }
                // The lines before a file opens or closes belong to the files of before.
                sinks.write(&mut out);
                match step {
                    Step::Line(_) => {}
                    Step::CommandLine(file) => sinks.command_line = Some(file),
                    Step::Debug(file) => sinks.debug = file,
                    Step::Tester(sink) => sinks.tester = sink,
                    Step::Sync => sinks.sync(),
                }
            }
            if left_out > 0 {
                let _ = writeln!(out, "{left_out} lines left out: the disk was too slow");
            }
            sinks.write(&mut out);
            self.queue().done += count;
            self.idle.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, Sender, channel};

    /// A file on a disk that finishes a write only when it is told to.
    struct SlowDisk {
        began: Sender<()>,
        finish: Receiver<()>,
        text: Arc<Mutex<String>>,
    }

    impl Write for SlowDisk {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let _ = self.began.send(());
            let _ = self.finish.recv();
            *self.text.lock().unwrap() += std::str::from_utf8(bytes).unwrap();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Target for SlowDisk {
        fn sync(&mut self) {}
    }

    #[test]
    fn who_logs_never_waits_for_the_disk() {
        static WRITER: LogWriter = LogWriter::new();
        let (began, writes) = channel();
        let (finish, wait) = channel();
        let text = Arc::new(Mutex::new(String::new()));
        // Without the thread nothing is kept.
        WRITER.line(b"lost\n");
        WRITER.start();
        WRITER.step(Step::CommandLine(Box::new(SlowDisk {
            began,
            finish: wait,
            text: text.clone(),
        })));
        WRITER.line(b"one\n");
        writes.recv().unwrap();
        // The disk is in the middle of the first line. The next lines are taken all the same.
        for line in ["two\n", "three\n"] {
            WRITER.line(line.as_bytes());
        }
        WRITER.line(&vec![b'x'; QUEUE_BYTES]);
        assert_eq!(*text.lock().unwrap(), "");
        assert!(!WRITER.drain(Duration::ZERO));
        // Both writes finish: the first line, then all that waited in one.
        finish.send(()).unwrap();
        finish.send(()).unwrap();
        assert!(WRITER.drain(Duration::from_secs(60)));
        assert_eq!(
            *text.lock().unwrap(),
            "one\ntwo\nthree\n1 lines left out: the disk was too slow\n"
        );
        assert_eq!(writes.try_iter().count(), 1);
    }
}

use std::io::Write;

/// Where `print` and the runtime's own error output go.
///
/// Kahlua writes to the `PrintStream` the thread was built with (`KahluaThread.getOut`, used by
/// `BaseLib.java:312`), and a `PrintStream` swallows write errors. So a closed pipe must not fail a
/// Lua program, and must not panic: Rust ignores `SIGPIPE`, so `kahlua script.lua | head -1` gets
/// `EPIPE`, and `println!` would panic on it.
#[derive(Default)]
pub(crate) enum Output {
    #[default]
    Stdout,
    Sink(Box<dyn FnMut(&str) + Send>),
}

impl Output {
    pub fn write_line(&mut self, text: &str) {
        match self {
            Self::Stdout => write_line(&mut std::io::stdout().lock(), text),
            Self::Sink(sink) => sink(text),
        }
    }
}

fn write_line(out: &mut impl Write, text: &str) {
    let _ = writeln!(out, "{text}");
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    struct Closed;

    impl Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
    }

    #[test]
    fn a_closed_pipe_is_swallowed_as_a_print_stream_swallows_it() {
        write_line(&mut Closed, "a line nobody reads");
    }

    #[test]
    fn a_sink_receives_whole_lines_without_the_newline() {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let recorded = lines.clone();
        let mut output = Output::Sink(Box::new(move |line| recorded.lock().unwrap().push(line.to_owned())));
        output.write_line("first");
        output.write_line("");
        assert_eq!(*lines.lock().unwrap(), ["first", ""]);
    }
}

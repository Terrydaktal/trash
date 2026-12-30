use std::io::{self, BufRead, Write};
use std::mem::MaybeUninit;

use unicode_width::UnicodeWidthStr;

struct TerminalMode(libc::termios);

impl TerminalMode {
    fn enter() -> io::Result<Self> {
        let mut original = MaybeUninit::uninit();
        // SAFETY: tcgetattr initializes the supplied termios on success.
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, original.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: tcgetattr succeeded above.
        let original = unsafe { original.assume_init() };
        let mut mode = original;
        // Canonical editing consumes Esc+Backspace before we can see it.
        // Read Ctrl+C as input too, so cancellation restores the terminal.
        mode.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ECHONL | libc::ISIG | libc::IEXTEN);
        mode.c_cc[libc::VMIN] = 1;
        mode.c_cc[libc::VTIME] = 0;
        Self::set(&mode)?;
        Ok(Self(original))
    }

    fn set(mode: &libc::termios) -> io::Result<()> {
        // SAFETY: mode is initialized and remains valid for the call.
        if unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, mode) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for TerminalMode {
    fn drop(&mut self) {
        let _ = Self::set(&self.0);
    }
}

pub(super) fn read(prompt: &str) -> io::Result<Option<String>> {
    let input = io::stdin().lock();
    let mut output = io::stderr().lock();
    let mode = TerminalMode::enter()?;
    output.write_all(prompt.as_bytes())?;
    output.flush()?;
    let result = edit(input, &mut output, mode.0.c_cc[libc::VERASE]);
    writeln!(output)?;
    result
}

enum Erase {
    Character,
    Word,
    Line,
}

fn edit(input: impl BufRead, mut output: impl Write, erase: u8) -> io::Result<Option<String>> {
    let mut bytes = input.bytes();
    let mut reply = Vec::new();
    while let Some(byte) = bytes.next().transpose()? {
        let action = match byte {
            b'\n' | b'\r' => return Ok(String::from_utf8(reply).ok()),
            b'\x1b' => match bytes.next().transpose()? {
                Some(8 | 127) => Erase::Word,
                _ => return Ok(None),
            },
            8 if erase != 8 => Erase::Word,
            23 => Erase::Word, // Ctrl+W
            21 => Erase::Line, // Ctrl+U
            8 | 127 => Erase::Character,
            0..=31 => return Ok(None),
            _ => {
                reply.push(byte);
                output.write_all(&[byte])?;
                continue;
            }
        };
        let Ok(text) = std::str::from_utf8(&reply) else {
            return Ok(None);
        };
        let kept = match action {
            // Keep a path together, including its slashes and punctuation.
            Erase::Word => text
                .trim_end()
                .trim_end_matches(|c: char| !c.is_whitespace())
                .len(),
            Erase::Line => 0,
            Erase::Character => text.char_indices().next_back().map_or(0, |(i, _)| i),
        };
        for _ in 0..text[kept..].width() {
            output.write_all(b"\x08 \x08")?;
        }
        reply.truncate(kept);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ctrl_backspace_preserves_previous_words_and_plain_backspace_erases_one_character() {
        for key in ["\x1b\x7f", "\x1b\x08", "\x08", "\x17"] {
            let keys = format!("app /wrong/path  {key}codexx\x7f\n");
            let reply = edit(keys.as_bytes(), io::sink(), 127).unwrap();
            assert_eq!(reply.as_deref(), Some("app codex"));
        }
        let reply = edit(&b"codexx\x08\n"[..], io::sink(), 8).unwrap();
        assert_eq!(reply.as_deref(), Some("codex"));
    }

    #[test]
    fn editing_never_submits_without_enter() {
        for suffix in ["", "\x03", "\x04", "\x1b\x7f", "\x1b[A\n"] {
            let keys = format!("/tmp/trash{suffix}");
            assert_eq!(edit(keys.as_bytes(), io::sink(), 127).unwrap(), None);
        }
    }
}

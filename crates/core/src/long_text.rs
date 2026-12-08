//! Long text as every command takes it: typed, piped with `-`, or from
//! `--NAME-file`, bounded and given up at the deadline.

use std::io::{IsTerminal as _, Read};
use std::path::Path;

use anyhow::Result;

use crate::ctx::{Ctx, locked};
use crate::error::Failure;

impl Ctx {
    /// Reads on a thread of its own, given up at the deadline: a pipe that
    /// never closes must not outlast the command.
    pub(crate) fn read_bounded(
        &self,
        what: &str,
        from: &str,
        read: impl FnOnce() -> std::io::Result<Vec<u8>> + Send + 'static,
    ) -> Result<Vec<u8>> {
        let (done, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(read()));
        match answer.recv_timeout(self.remaining()?) {
            Ok(read) => read.map_err(|error| {
                Failure::usage(format!("cannot read the {what} from {from}: {error}")).into()
            }),
            Err(_) => Err(Failure::timed_out(format!(
                "the {what} from {from} was still open at the --timeout deadline"
            ))
            .hint(format!(
                "close the pipe, or pass the {what} as a value or a file"
            ))
            .into()),
        }
    }

    /// Long text as every command takes it: `value` as typed, stdin when it
    /// is `-`, or the file `--{name}-file` names (`None` when neither was
    /// given, and both is exit 2). `name` is the argument's: `description`,
    /// `text`. Text from stdin or a file loses its `\r`s and trailing
    /// whitespace, must hold something, and is at most `limit` bytes when
    /// there is one: read one byte past it and no further, so a log of any
    /// size is refused without first being held in memory.
    pub fn long_text(
        &self,
        name: &str,
        value: Option<&str>,
        file: Option<&Path>,
        limit: Option<usize>,
    ) -> Result<Option<LongText>> {
        let cap = limit.map_or(u64::MAX, |limit| limit as u64 + 1);
        let what = name.replace('-', " ");
        let raw;
        let (from, piped) = match (value, file) {
            (Some(_), Some(path)) => {
                return Err(Failure::usage(format!(
                    "the {what} came both as a value and as the file {}",
                    path.display()
                ))
                .hint(format!("pass the {what} or --{name}-file, not both"))
                .into());
            }
            (None, None) => return Ok(None),
            (Some(text), None) if text != "-" => {
                if let Some(limit) = limit.filter(|limit| text.len() > *limit) {
                    return Err(too_long(&what, "the command line", limit));
                }
                return Ok(Some(LongText {
                    text: text.to_owned(),
                    piped: false,
                }));
            }
            (Some(_), None) => {
                match locked(&self.stdin).take() {
                    Some(given) => raw = given.into_bytes(),
                    None => {
                        let stdin = std::io::stdin();
                        if stdin.is_terminal() {
                            return Err(Failure::usage(format!(
                                "`-` reads the {what} from stdin, and nothing is piped in"
                            ))
                            .hint(format!("pipe it in, or pass --{name}-file PATH"))
                            .into());
                        }
                        raw = self.read_bounded(&what, "stdin", move || {
                            let mut raw = Vec::new();
                            stdin.take(cap).read_to_end(&mut raw).map(|_| raw)
                        })?;
                    }
                }
                ("stdin".to_owned(), true)
            }
            (None, Some(path)) => {
                let owned = path.to_owned();
                // A FIFO with no writer blocks in open itself.
                raw = self.read_bounded(&what, &path.display().to_string(), move || {
                    let mut raw = Vec::new();
                    std::fs::File::open(owned)?
                        .take(cap)
                        .read_to_end(&mut raw)
                        .map(|_| raw)
                })?;
                (path.display().to_string(), false)
            }
        };
        // The size first: a cut at the cap can land inside a character.
        if let Some(limit) = limit.filter(|limit| raw.len() > *limit) {
            return Err(too_long(&what, &from, limit));
        }
        let raw = String::from_utf8(raw)
            .map_err(|_| Failure::usage(format!("the {what} from {from} is not UTF-8 text")))?;
        let text = raw.replace("\r\n", "\n").trim_end().to_owned();
        if text.trim().is_empty() {
            return Err(Failure::usage(format!("the {what} from {from} is empty")).into());
        }
        Ok(Some(LongText { text, piped }))
    }
}

/// A long text past its limit, wherever it came from.
fn too_long(what: &str, from: &str, limit: usize) -> anyhow::Error {
    Failure::usage(format!(
        "the {what} from {from} is more than {} KiB",
        limit / 1024
    ))
    .hint("cut it to the part worth reading first, such as with `tail -200`")
    .into()
}

/// What [`Ctx::long_text`] read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongText {
    pub text: String,
    /// It came from stdin: program output, as `ado … comment -` posts it.
    pub piped: bool,
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_read_that_never_ends_gives_up_at_the_deadline() {
        let globals = crate::ctx::Globals {
            timeout: Some(std::time::Duration::from_secs(1)),
            ..Default::default()
        };
        let setup = crate::ctx::Setup::fake(crate::testing::FakeTransport::default());
        let ctx = crate::ctx::Ctx::new(globals, setup, "agent-cli");
        let started = std::time::Instant::now();
        let error = ctx
            .read_bounded("sql", "stdin", || {
                std::thread::sleep(std::time::Duration::from_secs(10));
                Ok(Vec::new())
            })
            .unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert!(format!("{error:#}").contains("was still open at the --timeout deadline"));
    }

    use std::path::Path;

    use crate::testing::{FakeTransport, ctx};
    use crate::{Exit, Failure, Setup};

    fn exit(error: &anyhow::Error) -> Exit {
        error
            .downcast_ref::<Failure>()
            .map(|failure| failure.exit)
            .unwrap()
    }

    #[test]
    fn long_text_is_typed_piped_with_a_dash_or_read_from_a_file_and_capped() {
        let piped = |text: &str| ctx(Setup::fake(FakeTransport::default()).with_stdin(text));
        let typed = piped("");
        let read =
            |ctx: &super::Ctx, value, file, limit| ctx.long_text("description", value, file, limit);
        assert_eq!(read(&typed, None, None, None).unwrap(), None);
        let got = read(&typed, Some("  kept as typed \n"), None, None)
            .unwrap()
            .unwrap();
        assert_eq!(
            (got.text.as_str(), got.piped),
            ("  kept as typed \n", false)
        );

        let got = read(&piped("# Why\r\n\r\nBecause\r\n\n"), Some("-"), None, None)
            .unwrap()
            .unwrap();
        assert_eq!((got.text.as_str(), got.piped), ("# Why\n\nBecause", true));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("why.md");
        std::fs::write(&path, "**Why**\n").unwrap();
        let got = read(&typed, None, Some(&path), Some(64)).unwrap().unwrap();
        assert_eq!((got.text.as_str(), got.piped), ("**Why**", false));
        let big = dir.path().join("big.md");
        std::fs::write(&big, "x".repeat(1025)).unwrap();

        for (ctx, value, file, limit, said) in [
            (
                piped(""),
                Some("-"),
                None,
                None,
                "the description from stdin is empty",
            ),
            (
                piped(&"x".repeat(1025)),
                Some("-"),
                None,
                Some(1024),
                "the description from stdin is more than 1 KiB",
            ),
            (
                piped(""),
                None,
                Some(big.as_path()),
                Some(1024),
                "big.md is more than 1 KiB",
            ),
            (
                piped(""),
                Some("x"),
                Some(path.as_path()),
                None,
                "both as a value and as the file",
            ),
            (
                piped(""),
                None,
                Some(Path::new("/nonexistent/why.md")),
                None,
                "cannot read the description from /nonexistent/why.md",
            ),
        ] {
            let error = read(&ctx, value, file, limit).unwrap_err();
            assert_eq!(exit(&error), Exit::Usage, "{error:#}");
            assert!(error.to_string().contains(said), "{error:#}");
        }
    }

    #[test]
    fn a_long_text_limit_holds_for_a_value_a_file_and_a_cut_inside_a_character() {
        let setup = crate::ctx::Setup::fake(crate::testing::FakeTransport::default());
        let ctx = crate::ctx::Ctx::new(crate::ctx::Globals::default(), setup, "agent-cli");
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.txt");
        std::fs::write(&file, "a".repeat(10) + "\u{20ac}").unwrap();
        let said = |result: anyhow::Result<Option<crate::long_text::LongText>>| {
            format!("{:#}", result.unwrap_err())
        };
        let inline = "a".repeat(11);
        assert!(
            said(ctx.long_text("text", Some(&inline), None, Some(10)))
                .contains("from the command line is more than 0 KiB")
        );
        assert!(
            said(ctx.long_text("text", None, Some(&file), Some(11))).contains("is more than 0 KiB")
        );
        std::fs::write(&file, [b'a', 0xff]).unwrap();
        assert!(
            said(ctx.long_text("text", None, Some(&file), Some(10))).contains("is not UTF-8 text")
        );
        assert!(
            ctx.long_text("text", Some("fits"), None, Some(10))
                .unwrap()
                .is_some()
        );
    }
}

//! The command line.

use std::ffi::OsString;
use std::path::PathBuf;

use ropewalk_core::Target;

pub const HELP: &str = "\
Usage: ropewalk [-i KEY_FILE] [USER@HOST[:PORT]]

  -i KEY_FILE   log in with this private key
  -h, --help    show this text

Without -i, Ropewalk asks for a password. It does not look for keys by itself.";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Start {
    pub target: Option<Target>,
    pub key_file: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Start(Start),
    Help,
}

pub fn parse(args: impl Iterator<Item = OsString>) -> Result<Command, String> {
    let mut args = args;
    let mut start = Start::default();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(Command::Help),
            Some("-i") if start.key_file.is_none() => match args.next() {
                Some(path) if !path.is_empty() => start.key_file = Some(path.into()),
                _ => return Err("-i needs the path of a key file.".into()),
            },
            Some(text) if text.starts_with('-') => {
                return Err(format!("unknown or repeated option {text}"));
            }
            Some(text) if start.target.is_none() => {
                start.target = Some(text.parse().map_err(|e| format!("{e}"))?);
            }
            Some(_) => return Err("only one host can be given.".into()),
            None => return Err("the host is not valid text.".into()),
        }
    }
    if start.key_file.is_some() && start.target.is_none() {
        return Err("-i needs a host as well.".into());
    }
    Ok(Command::Start(start))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn accepts_host_and_key_in_any_order() {
        let expected = Command::Start(Start {
            target: Some("a@h:2222".parse().unwrap()),
            key_file: Some("/k".into()),
        });
        assert_eq!(run(&["-i", "/k", "a@h:2222"]).as_ref(), Ok(&expected));
        assert_eq!(run(&["a@h:2222", "-i", "/k"]), Ok(expected));
        assert_eq!(run(&[]), Ok(Command::Start(Start::default())));
        assert_eq!(run(&["--help"]), Ok(Command::Help));
    }

    #[test]
    fn refuses_mistakes() {
        for args in [
            &["h"][..],
            &["-i"],
            &["-i", "/k"],
            &["a@h", "b@h"],
            &["-x", "a@h"],
        ] {
            assert!(run(args).is_err(), "{args:?}");
        }
    }
}

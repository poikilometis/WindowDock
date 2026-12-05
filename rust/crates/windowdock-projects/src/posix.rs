use std::{
    env, io,
    process::{Child, Command},
    sync::{Mutex, mpsc},
    thread,
    time::Duration,
};

use crate::{
    ProcessIdentity,
    launch::{PreparedLaunch, configure_environment},
};

pub(crate) fn start_process(launch: &PreparedLaunch) -> io::Result<ProcessIdentity> {
    let reaper = reaper()?;
    let mut command = Command::new(&launch.program);
    command.args(&launch.argv);
    configure_environment(&mut command, launch);
    let child = command.spawn()?;
    let pid = child.id();
    let start_ticks =
        windowdock_agent::process_identity(pid).map_or(0, |process| process.start_ticks);
    reaper
        .send(child)
        .map_err(|_| io::Error::other("The project launcher reaper stopped."))?;
    Ok(ProcessIdentity { pid, start_ticks })
}

fn reaper() -> io::Result<mpsc::Sender<Child>> {
    static REAPER: Mutex<Option<mpsc::Sender<Child>>> = Mutex::new(None);
    let mut instance = REAPER
        .lock()
        .map_err(|_| io::Error::other("The project launcher reaper is unavailable."))?;
    if let Some(sender) = instance.as_ref() {
        return Ok(sender.clone());
    }
    let (sender, receiver) = mpsc::channel::<Child>();
    thread::Builder::new()
        .name("windowdock-project-reaper".into())
        .spawn(move || {
            let mut active = Vec::new();
            loop {
                if active.is_empty() {
                    let Ok(child) = receiver.recv() else {
                        break;
                    };
                    active.push(child);
                } else {
                    match receiver.recv_timeout(Duration::from_millis(250)) {
                        Ok(child) => active.push(child),
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                active.retain_mut(|child| match child.try_wait() {
                    Ok(None) => true,
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => true,
                    _ => false,
                });
            }
        })?;
    *instance = Some(sender.clone());
    Ok(sender)
}

/// Applies shell-style quoting and backslash escapes without invoking a shell or
/// interpreting operators, substitutions, variables, wildcard syntax or comments.
pub(crate) fn parse_arguments(text: &str) -> io::Result<Vec<String>> {
    let mut argv = Vec::new();
    let mut started = false;
    let mut word = String::new();
    let mut quote = None;
    let mut chars = text.chars().peekable();
    let malformed = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "The launcher arguments contain an unclosed quote or escape.",
        )
    };
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(current), ch) if current == ch => quote = None,
            (None, '\'' | '"') => {
                quote = Some(ch);
                started = true;
            }
            (None, ' ' | '\t' | '\r' | '\n') => {
                if started {
                    argv.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (None, '\\') => {
                let literal = chars.next().ok_or_else(malformed)?;
                if literal != '\n' {
                    word.push(literal);
                    started = true;
                }
            }
            (Some('"'), '\\') => match chars.peek().copied().ok_or_else(malformed)? {
                '$' | '"' | '\\' | '\u{0060}' => word.push(chars.next().expect("peeked escape")),
                '\n' => {
                    chars.next();
                }
                _ => word.push('\\'),
            },
            (_, literal) => {
                word.push(literal);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err(malformed());
    }
    if started {
        argv.push(word);
    }
    Ok(argv)
}

// Only executable and working-folder fields use expansion. Arguments are parsed
// directly and preserve literal dollar signs, backticks and metacharacters.
pub(crate) fn expand_path(input: &str) -> String {
    let mut output = String::new();
    let mut rest = input;
    if (rest == "~" || rest.starts_with("~/"))
        && let Ok(home) = env::var("HOME")
    {
        output.push_str(&home);
        rest = &rest[1..];
    }
    while let Some((head, tail)) = rest.split_once('$') {
        output.push_str(head);
        let variable = match tail.strip_prefix('{') {
            Some(braced) => braced.split_once('}').filter(|(name, _)| valid_name(name)),
            None => {
                let length = tail.bytes().take_while(|&ch| name_char(ch)).count();
                let (name, remaining) = tail.split_at(length);
                valid_name(name).then_some((name, remaining))
            }
        };
        if let Some((name, remaining)) = variable {
            let end = tail.len() - remaining.len();
            match env::var(name) {
                Ok(value) => output.push_str(&value),
                Err(_) => {
                    output.push('$');
                    output.push_str(&tail[..end]);
                }
            }
            rest = remaining;
        } else {
            output.push('$');
            rest = tail;
        }
    }
    output.push_str(rest);
    output
}

fn name_char(ch: u8) -> bool {
    ch.is_ascii_alphanumeric() || ch == b'_'
}

fn valid_name(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(|&ch| ch.is_ascii_alphabetic() || ch == b'_')
        && name.bytes().all(name_char)
}

#[cfg(target_os = "linux")]
pub(crate) fn default_terminal() -> (String, String) {
    use std::path::Path;

    use crate::launch::resolve_program;

    [
        ("x-terminal-emulator", ""),
        ("kgx", ""),
        ("gnome-terminal", ""),
        ("konsole", ""),
        ("xfce4-terminal", ""),
        ("foot", ""),
        ("kitty", ""),
        ("alacritty", ""),
        ("wezterm", "start"),
        ("xterm", ""),
    ]
    .into_iter()
    .find(|(program, _)| resolve_program(Path::new(program), Path::new("/"), false).is_ok())
    .map_or_else(
        || ("x-terminal-emulator".into(), String::new()),
        |(program, args)| (program.into(), args.into()),
    )
}

#[cfg(target_os = "macos")]
pub(crate) fn default_terminal() -> (String, String) {
    ("/usr/bin/open".into(), "-a Terminal .".into())
}

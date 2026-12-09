//! The in-game admin list — SourceMod's `configs/admins.cfg`.
//!
//! This is deliberately separate from armourer's own accounts. Having a login on the website
//! must never quietly make you an admin in the game: that mistake ends with someone's
//! `sm_ban` on a friend because a password got shared.
//!
//! One honest caveat, said on the page too: the csgo-server container rewrites this file from
//! its `CSGO_ADMINS` variable every time it starts. Changes made here take effect now (via
//! `sm_rehash`) and are lost at the next container start until the container is taught to
//! prefer a host-provided file. See Milestone 12 in the plan.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// One admin block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub steam_id: String,
    pub name: String,
    /// SourceMod's flag letters. `z` is the whole map.
    pub flags: String,
    /// The `// Timmy` comment SourceMod's own examples use, kept so the file still reads like
    /// someone wrote it.
    pub comment: Option<String>,
}

/// The file, split into what we understand and what we pass through untouched.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Admins {
    pub entries: Vec<Entry>,
    /// Anything that was not an admin block — a `Groups` block, a stray comment — kept verbatim
    /// and written back at the end.
    pub extras: Vec<String>,
}

/// Where SourceMod looks for it.
pub fn path(game_dir: &Path) -> PathBuf {
    game_dir
        .join("csgo")
        .join("addons")
        .join("sourcemod")
        .join("configs")
        .join("admins.cfg")
}

/// `STEAM_0:1:12345` and nothing else.
///
/// The shape is checked rather than the checksum: a typo'd SteamID is a silent "not an admin",
/// and the shape catches the typos people actually make.
pub fn is_valid_steam_id(text: &str) -> bool {
    let text = text.trim();
    let Some(rest) = text.strip_prefix("STEAM_") else {
        return false;
    };
    let parts: Vec<&str> = rest.split(':').collect();
    let [a, b, id] = parts[..] else {
        return false;
    };
    a.len() == 1
        && a.chars().next().is_some_and(|c| ('0'..='5').contains(&c))
        && b.len() == 1
        && b.chars().next().is_some_and(|c| c == '0' || c == '1')
        && !id.is_empty()
        && id.chars().all(|c| c.is_ascii_digit())
}

/// Read the file. A missing file is an empty list, not an error: SourceMod ships without one.
pub fn read(game_dir: &Path) -> Result<Admins> {
    let path = path(game_dir);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(parse(&text)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Admins::default()),
        Err(err) => Err(Error::Io(err).context(format!("could not read {}", path.display()))),
    }
}

/// A small state machine over the block format, rather than a regex pile: SourceMod's own
/// examples put comments in three different places and people edit this file by hand.
pub fn parse(text: &str) -> Admins {
    let mut admins = Admins::default();
    let mut lines = text.lines().peekable();
    // Where in the file we are: a comment above the block is a header, one inside belongs to
    // the entry below it, and one after the block is the owner's note to themselves.
    #[derive(PartialEq)]
    enum At {
        Before,
        Inside,
        After,
    }
    let mut at = At::Before;
    let mut pending_comment: Option<String> = None;

    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(comment) = trimmed.strip_prefix("//") {
            let comment = comment.trim().to_string();
            match at {
                // A header comment is dropped rather than kept: `render` writes its own, and
                // keeping the old one would grow the file on every save.
                At::Before => continue,
                At::Inside => match pending_comment {
                    Some(existing) => pending_comment = Some(format!("{existing} {comment}")),
                    None => pending_comment = Some(comment),
                },
                At::After => admins.extras.push(format!("// {comment}")),
            }
            continue;
        }
        if trimmed == "\"Admins\"" {
            at = At::Inside;
            continue;
        }
        // A quoted steamid opens a block; the closing brace of the file ends the section.
        if trimmed == "}" && at == At::Inside {
            // The outer close. Anything after this belongs to the owner, not to an entry.
            at = At::After;
        }
        if trimmed.starts_with('"')
            && !trimmed.starts_with("\"flags\"")
            && !trimmed.starts_with("\"name\"")
        {
            let steam_id = trimmed
                .trim_matches('"')
                .split_whitespace()
                .next()
                .unwrap_or("");
            let mut entry = Entry {
                steam_id: steam_id.to_string(),
                name: "Admin".to_string(),
                flags: "z".to_string(),
                comment: pending_comment.take(),
            };
            // The block body: `"flags" "z"` and `"name" "Timmy"`.
            while let Some(inner) = lines.peek() {
                let inner = inner.trim();
                if inner == "}" {
                    lines.next();
                    break;
                }
                if let Some(rest) = inner.strip_prefix("\"flags\"") {
                    entry.flags = rest.trim().trim_matches('"').to_string();
                } else if let Some(rest) = inner.strip_prefix("\"name\"") {
                    entry.name = rest.trim().trim_matches('"').to_string();
                }
                lines.next();
            }
            admins.entries.push(entry);
            continue;
        }
        // Anything else (a Groups block, a cvar, a stray word) is passed through.
        if let Some(comment) = pending_comment.take() {
            admins.extras.push(format!("// {comment}"));
        }
        admins.extras.push(line.to_string());
    }
    if let Some(comment) = pending_comment {
        admins.extras.push(format!("// {comment}"));
    }
    admins
}

/// Write it back out in SourceMod's own shape.
pub fn render(admins: &Admins) -> String {
    let mut out = String::from(
        "// Admins, managed from armourer's /admins page.\n\
         // If your container sets CSGO_ADMINS, it rewrites this file when it starts.\n",
    );
    out.push_str("\"Admins\"\n{\n");
    for entry in &admins.entries {
        if let Some(comment) = &entry.comment {
            out.push_str(&format!("\t// {comment}\n"));
        }
        out.push_str(&format!("\t\"{}\"\n\t{{\n", entry.steam_id));
        out.push_str(&format!("\t\t\"flags\"    \"{}\"\n", entry.flags));
        out.push_str(&format!("\t\t\"name\"     \"{}\"\n", entry.name));
        out.push_str("\t}\n");
    }
    out.push_str("}\n");
    for extra in &admins.extras {
        out.push_str(extra);
        out.push('\n');
    }
    out
}

/// Add someone. Refuses a bad SteamID and a duplicate.
pub fn add(admins: &mut Admins, steam_id: &str, name: &str, flags: &str) -> Result<()> {
    let steam_id = steam_id.trim();
    if !is_valid_steam_id(steam_id) {
        return Err(Error::invalid(
            "that does not look like a SteamID — they look like STEAM_0:1:1234567",
        ));
    }
    if admins
        .entries
        .iter()
        .any(|entry| entry.steam_id == steam_id)
    {
        return Err(Error::invalid(format!("{steam_id} is already on the list")));
    }
    let name = name.trim();
    let name = if name.is_empty() { "Admin" } else { name };
    if name.chars().count() > 40 || name.contains(['"', ';', '\n']) {
        return Err(Error::invalid(
            "a display name is up to 40 characters with no quotes or semicolons",
        ));
    }
    let flags = flags.trim();
    let flags = if flags.is_empty() { "z" } else { flags };
    if !flags
        .chars()
        .all(|c| c.is_ascii_alphabetic() || c == 'a' || c == 'z')
    {
        return Err(Error::invalid(
            "flags are letters only — `z` gives everything, `abc` picks a few",
        ));
    }
    admins.entries.push(Entry {
        steam_id: steam_id.to_string(),
        name: name.to_string(),
        flags: flags.to_lowercase(),
        comment: None,
    });
    Ok(())
}

/// Take someone off. The last one stays: an admin list with no admins is a server nobody can
/// moderate, and it is almost always a slip of the mouse.
pub fn remove(admins: &mut Admins, steam_id: &str) -> Result<()> {
    if admins.entries.len() <= 1 {
        return Err(Error::invalid(
            "that is the only admin on the list, and a server with no in-game admin is a bad \
             afternoon — add whoever is replacing them first",
        ));
    }
    let before = admins.entries.len();
    admins.entries.retain(|entry| entry.steam_id != steam_id);
    if admins.entries.len() == before {
        return Err(Error::invalid(format!("{steam_id} is not on the list")));
    }
    Ok(())
}

/// Write the file back to the game folder.
/// Where a host-managed admin list goes: `<mount>/config/admins.cfg`. A container that
/// supports it copies that file over SourceMod's own at every start, which is the only way a
/// change here survives a restart.
pub fn host_path(game_dir: &Path) -> PathBuf {
    crate::mods::inventory::host_config_dir(game_dir).join("admins.cfg")
}

/// What a write actually touched.
#[derive(Debug, Clone, Default)]
pub struct Written {
    /// SourceMod's own file — this is the one `sm_rehash` picks up right now.
    pub live: PathBuf,
    /// The host file, when it could be written. `None` means the change will not survive a
    /// container restart, which is worth saying out loud.
    pub durable: Option<PathBuf>,
    /// Why the durable copy failed, if it did.
    pub durable_problem: Option<String>,
}

pub fn write(game_dir: &Path, admins: &Admins) -> Result<Written> {
    let path = path(game_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| Error::Io(e).context(format!("could not create {}", parent.display())))?;
    }
    let text = render(admins);
    std::fs::write(&path, &text)
        .map_err(|e| Error::Io(e).context(format!("could not write {}", path.display())))?;

    // The durable copy is best-effort: the live file is already correct, and failing to write
    // next to it should not look like the whole edit failed. It is reported, not swallowed.
    let host = host_path(game_dir);
    let mut durable = None;
    let mut durable_problem = None;
    match host.parent() {
        Some(parent) => {
            match std::fs::create_dir_all(parent).and_then(|()| std::fs::write(&host, &text)) {
                Ok(()) => durable = Some(host),
                Err(err) => {
                    durable_problem = Some(format!("{}: {}", host.display(), err));
                }
            }
        }
        None => durable_problem = Some(format!("{} has no parent folder", host.display())),
    }

    Ok(Written {
        live: path,
        durable,
        durable_problem,
    })
}

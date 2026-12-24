//! `dctool release`. What a release has to be is decided in dcd-release, by
//! the same code as in the updater; here are the files and the messages.

mod flags;
mod github;
mod publish;
#[cfg(test)]
mod tests;
mod trackers;

use std::path::Path;

use dcd_release::{
    ARCHITECTURES, Channel, INFO_NAME, Info, KeyFiles, PublicKey, SIGNATURE_NAME, SUMS_NAME,
    SigningKey, Sums, check_info, check_set, format_sums, hash, package_name,
};

use crate::console::{Console, Failure, Result, file_error, open, read, write, write_new};
use crate::json;
use flags::{FlagError, Flags};

pub use github::{API, Account};

pub const COMMANDS: [&str; 10] = [
    "keygen", "notes", "sums", "sign", "check", "draft", "verify", "publish", "feed", "trackers",
];

/// The layout of the database that this source has. `release.json` tells it to
/// the updater, which has to know before it goes back to an older version.
const SCHEMA: i64 = number(include_bytes!("../../store/schema_version"));

/// Reads the one number in a file; anything else in it ends the build.
const fn number(text: &[u8]) -> i64 {
    let (mut number, mut at) = (0, 0);
    while at < text.len() {
        match text[at] {
            digit @ b'0'..=b'9' => number = 10 * number + (digit - b'0') as i64,
            b'\n' if at > 0 && at + 1 == text.len() => {}
            _ => panic!("not a number and a line end"),
        }
        at += 1;
    }
    assert!(number > 0, "layouts are counted from 1");
    number
}

/// Runs a command and gives back the exit code.
pub fn run(command: &str, args: &[&str], account: Account, console: &mut Console<'_>) -> u8 {
    let flags = match Flags::parse(args) {
        Ok(flags) => flags,
        Err(error) => {
            let _ = match &error {
                FlagError::Help => Ok(()),
                error => writeln!(console.errors, "{error}"),
            };
            let _ = write!(console.errors, "Usage of {command}:\n{}", Flags::help());
            return if error == FlagError::Help { 0 } else { 2 };
        }
    };
    let result = match command {
        "keygen" => keygen(&flags, console),
        "notes" => notes(&flags, console),
        "sums" => sums(&flags),
        "sign" => sign(&flags),
        "check" => check(&flags, console),
        "draft" => publish::draft(&flags, account, console),
        "verify" => publish::verify(&flags, account, console),
        "publish" => publish::publish(&flags, account, console),
        "feed" => publish::feed(&flags, account, console),
        "trackers" => trackers::write_list(&flags, console),
        _ => Err(Failure::new("there is no such command")),
    };
    let Err(error) = result else { return 0 };
    let _ = writeln!(console.errors, "dctool release {command}: {error}");
    1
}

fn need(values: &[&str]) -> Result<()> {
    if values.iter().any(|value| value.is_empty()) {
        return Err(Failure::new("missing a required flag"));
    }
    Ok(())
}

/// The names of the packages of a version.
fn packages(version: &str) -> [String; 4] {
    ARCHITECTURES.map(|architecture| package_name(version, architecture))
}

fn public_key(flags: &Flags) -> Result<PublicKey> {
    if flags.public.is_empty() {
        return Err(Failure::new("missing -pub"));
    }
    Ok(PublicKey::parse(&read(flags.public.as_ref())?)?)
}

/// The section of a version in the changelog.
fn notes_of(flags: &Flags, version: &str) -> Result<String> {
    let changelog = read(flags.changelog.as_ref())?;
    let changelog = String::from_utf8_lossy(&changelog);
    Ok(dcd_release::notes(&changelog, version)?)
}

/// The SHA-256 of a file that can be large.
fn hash_file(path: &Path) -> Result<String> {
    let hash = hash(open(path)?);
    let (hash, _) = hash.map_err(|error| file_error("read", path, &error))?;
    Ok(hash)
}

fn keygen(flags: &Flags, console: &mut Console<'_>) -> Result<()> {
    need(&[&flags.key, &flags.public])?;
    let (private, public) = (Path::new(&flags.key), Path::new(&flags.public));
    for path in [private, public] {
        if path.symlink_metadata().is_ok() {
            return Err(Failure::new(format!(
                "{} already exists; a new key would make earlier releases unverifiable by older versions",
                path.display()
            )));
        }
    }
    let files = KeyFiles::generate()?;
    write_new(private, &files.private, 0o600)?;
    write_new(public, &files.public, 0o644)?;
    writeln!(
        console.out,
        "key {}: private key in {} (keep it secret), public key in {} (commit it)",
        PublicKey::parse(files.public.as_bytes())?.id(),
        private.display(),
        public.display()
    )?;
    Ok(())
}

fn notes(flags: &Flags, console: &mut Console<'_>) -> Result<()> {
    need(&[&flags.version])?;
    writeln!(console.out, "{}", notes_of(flags, &flags.version)?)?;
    Ok(())
}

/// Writes the list of the packages, and `release.json`, which is in it.
fn sums(flags: &Flags) -> Result<()> {
    need(&[&flags.version, &flags.folder])?;
    let channel = match &*flags.channel {
        "release" => Channel::Release,
        "test" => Channel::Test,
        _ => return Err(Failure::new("-channel is release or test")),
    };
    let folder = Path::new(&flags.folder);
    let mut sums = Sums::new();
    for name in packages(&flags.version) {
        let hash = hash_file(&folder.join(&name))?;
        sums.insert(name, hash);
    }
    // It is signed with the rest: from 2.0.0 on a set that was made to try the
    // updater cannot be passed off as a release, whatever key it is signed with
    let info = json::line(&Info {
        version: flags.version.clone(),
        schema: SCHEMA,
        channel: Some(channel),
    })?;
    write(&folder.join(INFO_NAME), &info)?;
    sums.insert(INFO_NAME.to_owned(), hash(info.as_bytes())?.0);
    write(&folder.join(SUMS_NAME), format_sums(&sums))
}

fn sign(flags: &Flags) -> Result<()> {
    need(&[&flags.key, &flags.folder])?;
    let key = SigningKey::parse(&read(flags.key.as_ref())?)?;
    let folder = Path::new(&flags.folder);
    let sums = read(&folder.join(SUMS_NAME))?;
    write(&folder.join(SIGNATURE_NAME), key.sign(&sums))
}

fn check(flags: &Flags, console: &mut Console<'_>) -> Result<()> {
    need(&[&flags.version, &flags.folder])?;
    let key = public_key(flags)?;
    let folder = Path::new(&flags.folder);
    let sums = read(&folder.join(SUMS_NAME))?;
    let signature = read(&folder.join(SIGNATURE_NAME))?;
    // A file that cannot be read is one that is missing
    let mut hashes = Sums::new();
    for name in packages(&flags.version) {
        if let Ok(hash) = hash_file(&folder.join(&name)) {
            hashes.insert(name, hash);
        }
    }
    let info = read(&folder.join(INFO_NAME)).ok();
    if let Some(info) = &info {
        hashes.insert(INFO_NAME.to_owned(), hash(&**info)?.0);
    }
    let list = check_set(&flags.version, &key, &sums, &signature, &hashes)?;
    check_info(&flags.version, &list, &info.unwrap_or_default())?;
    say_checked(&flags.version, &key, console)
}

fn say_checked(what: &str, key: &PublicKey, console: &mut Console<'_>) -> Result<()> {
    writeln!(
        console.out,
        "{what}: {} packages, list and signature (key {}) check out",
        ARCHITECTURES.len(),
        key.id()
    )?;
    Ok(())
}

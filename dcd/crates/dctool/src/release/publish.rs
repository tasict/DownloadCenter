use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use dcd_release::{
    INFO_NAME, SIGNATURE_NAME, SUMS_NAME, build_feed, check_release, is_prerelease, is_version,
};

use super::flags::Flags;
use super::github::{Account, Entry, GitHub};
use super::{need, notes_of, packages, public_key, say_checked};
use crate::console::{Console, Failure, Result, file_error, read, write};
use crate::json;

/// Creates the draft, or fills one again that an earlier attempt has left. What
/// is published is never touched.
pub fn draft(flags: &Flags, account: Account, console: &mut Console<'_>) -> Result<()> {
    need(&[&flags.version, &flags.commit, &flags.folder])?;
    let github = GitHub::new(flags, account)?;
    let version = &flags.version;
    let notes = notes_of(flags, version)?;
    let tag = format!("v{version}");
    let folder = Path::new(&flags.folder);
    let mut files = [SUMS_NAME, SIGNATURE_NAME, INFO_NAME]
        .map(String::from)
        .to_vec();
    files.extend(packages(version));
    // Before anything is changed at GitHub
    for name in &files {
        let path = folder.join(name);
        let found = path.metadata();
        found.map_err(|error| file_error("stat", &path, &error))?;
    }
    let draft = match github.release_of(&tag)? {
        Some(entry) if !entry.release.draft => {
            return Err(Failure::new(format!("release {tag} is already published")));
        }
        Some(entry) => {
            writeln!(console.out, "refilling the existing draft release {tag}")?;
            // What an earlier attempt uploaded and this one does not is not
            // part of the release: it would be refused
            for asset in &entry.release.assets {
                if !files.contains(&asset.name) {
                    writeln!(console.out, "  deleting {}", asset.name)?;
                    github.delete(asset)?;
                }
            }
            entry
        }
        None => {
            let name = format!("Download Center {version}");
            let prerelease = is_prerelease(version);
            let draft = github.create_draft(&tag, &flags.commit, &name, &notes, prerelease)?;
            writeln!(console.out, "created draft release {tag}")?;
            draft
        }
    };
    for name in &files {
        if let Some(asset) = draft.release.asset(name) {
            github.delete(asset)?;
        }
        writeln!(console.out, "  uploading {name}")?;
        github.upload(&draft, name, read(&folder.join(name))?)?;
    }
    writeln!(console.out, "{}", draft.release.html_url)?;
    Ok(())
}

fn version_of(flags: &Flags) -> Result<String> {
    if !flags.version.is_empty() {
        return Ok(flags.version.clone());
    }
    let version = flags.tag.strip_prefix('v');
    let version = version.filter(|version| is_version(version));
    let version = version.ok_or_else(|| format!("tag {:?} is not v<version>", flags.tag));
    Ok(version.map_err(Failure::new)?.to_owned())
}

/// The draft of a tag, and its version.
fn draft_of(flags: &Flags, github: &GitHub) -> Result<(Entry, String)> {
    let version = version_of(flags)?;
    let tag = &flags.tag;
    match github.release_of(tag)? {
        Some(entry) if entry.release.draft => Ok((entry, version)),
        Some(_) => Err(Failure::new(format!("release {tag} is already published"))),
        None => Err(Failure::new(format!(
            "no release for {tag}: run tools/release.sh, which creates the draft before pushing the tag"
        ))),
    }
}

pub fn verify(flags: &Flags, account: Account, console: &mut Console<'_>) -> Result<()> {
    need(&[&flags.tag])?;
    let github = GitHub::new(flags, account)?;
    let key = public_key(flags)?;
    let (draft, version) = draft_of(flags, &github)?;
    check_release(&draft.release, &version, &key, &mut |asset| {
        github.open(asset)
    })?;
    say_checked(&format!("draft {}", flags.tag), &key, console)
}

pub fn publish(flags: &Flags, account: Account, console: &mut Console<'_>) -> Result<()> {
    need(&[&flags.tag])?;
    let github = GitHub::new(flags, account)?;
    let (draft, version) = draft_of(flags, &github)?;
    let notes = notes_of(flags, &version)?;
    github.publish(&draft, &notes, is_prerelease(&version))?;
    writeln!(console.out, "published {}", draft.release.html_url)?;
    Ok(())
}

pub fn feed(flags: &Flags, account: Account, console: &mut Console<'_>) -> Result<()> {
    need(&[&flags.out])?;
    let github = GitHub::new(flags, account)?;
    let key = public_key(flags)?;
    let releases = github.releases()?;
    let releases: Vec<_> = releases.into_iter().map(|entry| entry.release).collect();
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let (feed, left_out) = build_feed(
        github.repository(),
        &utc(now),
        &releases,
        &key,
        &mut |asset| github.open(asset),
    );
    for release in left_out {
        writeln!(console.errors, "left out {release}")?;
    }
    write(flags.out.as_ref(), json::lines(&feed, "  ")?)?;
    writeln!(
        console.out,
        "{}: {} releases",
        flags.out,
        feed.releases.len()
    )?;
    Ok(())
}

/// A Unix time as `2026-11-20T08:15:00Z`.
fn utc(time: u64) -> String {
    let (days, seconds) = (time / 86_400, time % 86_400);
    let is_leap = |year: u64| {
        year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
    };
    let (mut year, mut day) = (1970, days);
    while day >= 365 + u64::from(is_leap(year)) {
        day -= 365 + u64::from(is_leap(year));
        year += 1;
    }
    let february = 28 + u64::from(is_leap(year));
    let mut month = 1;
    for length in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30] {
        if day < length {
            break;
        }
        day -= length;
        month += 1;
    }
    let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    format!(
        "{year:04}-{month:02}-{:02}T{hour:02}:{minute:02}:{second:02}Z",
        day + 1
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn times() {
        for (time, text) in [
            (0, "1970-01-01T00:00:00Z"),
            (951_782_399, "2000-02-28T23:59:59Z"),
            (951_782_400, "2000-02-29T00:00:00Z"),
            (951_868_800, "2000-03-01T00:00:00Z"),
            (1_798_761_599, "2026-12-31T23:59:59Z"),
            (1_798_761_600, "2027-01-01T00:00:00Z"),
            (4_107_542_400, "2100-03-01T00:00:00Z"),
        ] {
            assert_eq!(super::utc(time), text);
        }
    }
}

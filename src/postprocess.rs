//! After the download: restore scrambled names, repair with par2 when needed, unpack, tidy up and
//! move to its final place.
//! par2 and the unpackers are separate programs; what is not installed is skipped.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;

use crate::engine::destination;
use crate::jobs::Job;
use crate::names;
use crate::settings::{Settings, free_path};
use crate::usenet::nzb;

/// The downloader's notes in a work folder.
pub const STATE_FILE: &str = ".state.json";
const UNPACK_DIR: &str = "_unpack";

pub struct Outcome {
    /// NONE, SUCCESS or FAILURE, as NZBGet names them.
    pub par: &'static str,
    /// NONE, SUCCESS, FAILURE or PASSWORD.
    pub unpack: &'static str,
    pub moved: &'static str,
    /// Where the result is.
    pub dest: Option<PathBuf>,
    pub message: Option<String>,
}

impl Outcome {
    pub fn ok(&self) -> bool {
        self.par != "FAILURE"
            && !["FAILURE", "PASSWORD"].contains(&self.unpack)
            && self.moved == "SUCCESS"
    }
}

/// The full path of a program on PATH.
fn program(names: &[&'static str]) -> Option<(&'static str, PathBuf)> {
    let path = std::env::var_os("PATH")?;
    names.iter().find_map(|name| {
        std::env::split_paths(&path)
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
            .map(|found| (*name, found))
    })
}

/// Runs a program in `dir`. Ok: what it printed. Err: the same, when it failed.
async fn run_in(dir: &Path, program: &Path, args: &[String]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|error| error.to_string())?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    if output.status.success() {
        Ok(text)
    } else {
        Err(text)
    }
}

/// The names of the files in a folder (not its sub-folders or hidden files), sorted.
pub(crate) fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort();
    names
}

pub(crate) fn extension(name: &str) -> Option<String> {
    let (_, extension) = name.rsplit_once('.')?;
    let fits =
        (2..=4).contains(&extension.len()) && extension.chars().all(|c| c.is_ascii_alphanumeric());
    fits.then(|| extension.to_lowercase())
}

/// The number at the end of `name.part03.rar`.
fn rar_part(lower: &str) -> Option<u32> {
    let stem = lower.strip_suffix(".rar")?;
    let (_, part) = stem.rsplit_once(".part")?;
    part.parse().ok()
}

/// Any volume of a RAR set: `.rar`, `.r00`, `.s00`.
fn is_rar_volume(name: &str) -> bool {
    extension(name).is_some_and(|e| {
        e == "rar"
            || (e.len() == 3
                && (e.starts_with('r') || e.starts_with('s'))
                && e[1..].parse::<u32>().is_ok())
    })
}

/// `name.7z.001`, `name.mkv.002`: a piece of a split file. Gives the name without the number.
fn split_piece(name: &str) -> Option<(&str, u32)> {
    let (stem, number) = name.rsplit_once('.')?;
    let fits =
        number.len() == 3 && number.chars().all(|c| c.is_ascii_digit()) && stem.contains('.');
    fits.then(|| (stem, number.parse().unwrap_or(0)))
}

/// Glues `name.ext.001`, `.002`... together when they are not an archive.
fn join_split(dir: &Path, names: &[String]) -> std::io::Result<()> {
    for first in names
        .iter()
        .filter(|name| split_piece(name).is_some_and(|(_, n)| n == 1))
    {
        let Some((stem, _)) = split_piece(first) else {
            continue;
        };
        if stem.to_lowercase().ends_with(".7z")
            || stem.to_lowercase().ends_with(".zip")
            || dir.join(stem).exists()
        {
            continue;
        }
        let pieces: Vec<&String> = names
            .iter()
            .filter(|name| split_piece(name).is_some_and(|(other, _)| other == stem))
            .collect();
        let mut out = std::fs::File::create(dir.join(stem))?;
        for piece in &pieces {
            std::io::copy(&mut std::fs::File::open(dir.join(piece))?, &mut out)?;
        }
        for piece in pieces {
            std::fs::remove_file(dir.join(piece))?;
        }
    }
    Ok(())
}

/// Repairs the download, which also gives files with scrambled names their real names.
async fn repair(
    dir: &Path,
    names: &[String],
    damaged: bool,
    memory: u64,
) -> (&'static str, Option<String>) {
    let mut sets: Vec<&String> = names
        .iter()
        .filter(|name| nzb::is_par2(name) && !nzb::is_par2_volume(name))
        .collect();
    if sets.is_empty() {
        sets = names
            .iter()
            .filter(|name| nzb::is_par2(name))
            .take(1)
            .collect();
    }
    if sets.is_empty() {
        let problem = damaged
            .then(|| "Articles are missing or damaged and there are no par2 files".to_string());
        return (if damaged { "FAILURE" } else { "NONE" }, problem);
    }
    let Some((_, par2)) = program(&["par2"]) else {
        let problem = damaged
            .then(|| "Articles are missing or damaged and par2 is not installed".to_string());
        return (if damaged { "FAILURE" } else { "NONE" }, problem);
    };
    for set in sets {
        // The other files are named too, so par2 finds the ones that carry a wrong name.
        let mut args = vec!["r".to_string(), "-q".to_string()];
        if memory > 0 {
            args.push(format!("-m{memory}"));
        }
        args.push(format!("./{set}"));
        args.extend(
            names
                .iter()
                .filter(|name| !nzb::is_par2(name))
                .map(|name| format!("./{name}")),
        );
        if let Err(output) = run_in(dir, &par2, &args).await {
            let last = output
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .unwrap_or_default();
            return (
                "FAILURE",
                Some(format!("par2 could not repair: {}", last.trim())),
            );
        }
    }
    // par2 keeps each damaged file next to the repaired one, as `name.1`.
    for left in files_in(dir) {
        let backup = left.rsplit_once('.').is_some_and(|(original, number)| {
            names.iter().any(|name| name == original) && number.chars().all(|c| c.is_ascii_digit())
        });
        if backup && !names.contains(&left) {
            let _ = tokio::fs::remove_file(dir.join(&left)).await;
        }
    }
    ("SUCCESS", None)
}

/// Unpacks one archive into the unpack folder.
async fn extract(
    dir: &Path,
    archive: &str,
    rar: bool,
    password: Option<&str>,
) -> Result<(), (&'static str, String)> {
    let tools: &[&'static str] = if rar {
        &["unrar", "7zz", "7z", "unar"]
    } else {
        &["7zz", "7z", "unar"]
    };
    let Some((tool, path)) = program(tools) else {
        return Err((
            "NONE",
            "No unpacker is installed (unrar, 7z or unar)".into(),
        ));
    };
    let file = format!("./{archive}");
    let args = match tool {
        "unrar" => vec![
            "x".into(),
            "-y".into(),
            "-o+".into(),
            format!("-p{}", password.unwrap_or("-")),
            file,
            format!("./{UNPACK_DIR}/"),
        ],
        "unar" => {
            let mut args = vec![
                "-q".into(),
                "-f".into(),
                "-D".into(),
                "-o".into(),
                UNPACK_DIR.into(),
            ];
            args.extend(
                password
                    .into_iter()
                    .flat_map(|password| ["-p".to_string(), password.to_string()]),
            );
            args.push(file);
            args
        }
        _ => vec![
            "x".into(),
            "-y".into(),
            // Without a password an empty one is given, so 7-Zip never waits for one to be typed.
            format!("-p{}", password.unwrap_or_default()),
            format!("-o{UNPACK_DIR}"),
            file,
        ],
    };
    run_in(dir, &path, &args)
        .await
        .map(|_| ())
        .map_err(|output| {
            let lower = output.to_lowercase();
            if lower.contains("password") || lower.contains("encrypted") {
                ("PASSWORD", "The archive needs a password".into())
            } else {
                let last = output
                    .lines()
                    .rev()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or_default();
                (
                    "FAILURE",
                    format!("{tool} could not unpack {archive}: {}", last.trim()),
                )
            }
        })
}

async fn unpack(dir: &Path, password: Option<&str>) -> (&'static str, Option<String>) {
    let names = files_in(dir);
    let archives: Vec<(&String, bool)> = names
        .iter()
        .filter_map(|name| {
            let lower = name.to_lowercase();
            let first_rar =
                lower.ends_with(".rar") && rar_part(&lower).is_none_or(|part| part == 1);
            let other =
                lower.ends_with(".7z") || lower.ends_with(".zip") || lower.ends_with(".7z.001");
            (first_rar || other).then_some((name, first_rar))
        })
        .collect();
    if archives.is_empty() {
        return ("NONE", None);
    }
    let target = dir.join(UNPACK_DIR);
    let _ = tokio::fs::remove_dir_all(&target).await;
    if let Err(error) = tokio::fs::create_dir_all(&target).await {
        return ("FAILURE", Some(format!("Can't unpack: {error}")));
    }
    for (archive, rar) in &archives {
        if let Err((status, problem)) = extract(dir, archive, *rar, password).await {
            let _ = tokio::fs::remove_dir_all(&target).await;
            return (status, Some(problem));
        }
    }
    // The archives are no longer needed; what was inside takes their place.
    let unpacked = async {
        for name in &names {
            let lower = name.to_lowercase();
            let packed = is_rar_volume(name)
                || [".7z", ".zip"].iter().any(|end| lower.ends_with(end))
                || split_piece(&lower).is_some_and(|(stem, _)| stem.ends_with(".7z"));
            if packed {
                tokio::fs::remove_file(dir.join(name)).await?;
            }
        }
        let mut entries = tokio::fs::read_dir(&target).await?;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name().to_string_lossy().into_owned();
            tokio::fs::rename(entry.path(), free_path(dir, &name)).await?;
        }
        tokio::fs::remove_dir_all(&target).await
    };
    match unpacked.await {
        Ok(()) => ("SUCCESS", None),
        Err(error) => ("FAILURE", Some(format!("Can't unpack: {error}"))),
    }
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Moves the work folder to its final place; copies when that is on another disk.
async fn move_to(from: PathBuf, to: PathBuf) -> std::io::Result<()> {
    if let Some(parent) = to.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    if tokio::fs::rename(&from, &to).await.is_ok() {
        return Ok(());
    }
    tokio::task::spawn_blocking(move || {
        copy_tree(&from, &to)?;
        std::fs::remove_dir_all(&from)
    })
    .await?
}

/// The same files in another folder: the same place on the disk under two names when that is
/// possible, so it costs no space, and copies otherwise.
fn link_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            link_tree(&entry.path(), &target)?;
        } else if std::fs::hard_link(entry.path(), &target).is_err() {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// A torrent was checked piece by piece while it came in and has its real names: it is only
/// unpacked and moved. The torrent's own folder stays as it is, to seed from.
async fn torrent(settings: &Settings, job: &Job, stage: &impl Fn(&'static str)) -> Outcome {
    let mut outcome = Outcome {
        par: "NONE",
        unpack: "NONE",
        moved: "NONE",
        dest: None,
        message: None,
    };
    let dir = settings.job_dir(job.id);
    let _ = tokio::fs::remove_dir_all(&dir).await;
    let (from, to) = (settings.torrent_dir(job.id), dir.clone());
    let linked = tokio::task::spawn_blocking(move || link_tree(&from, &to)).await;
    let moved = async {
        linked??;
        if settings.unpack {
            stage("Unpacking");
            // An archive that can't be unpacked is still what the torrent holds.
            let (status, problem) = unpack(&dir, None).await;
            match problem {
                Some(problem) => tracing::info!("{}: not unpacked: {problem}", job.name),
                None => outcome.unpack = status,
            }
        }
        stage("Moving");
        let dest = destination(settings, job);
        move_to(dir.clone(), dest.clone()).await?;
        Ok::<_, std::io::Error>(dest)
    };
    match moved.await {
        Ok(dest) => {
            outcome.moved = "SUCCESS";
            outcome.dest = Some(dest);
        }
        Err(error) => {
            outcome.moved = "FAILURE";
            outcome.message = Some(format!("Can't move the files of the torrent: {error}"));
            let _ = tokio::fs::remove_dir_all(&dir).await;
        }
    }
    outcome
}

pub async fn run(settings: &Settings, job: &Job, stage: &impl Fn(&'static str)) -> Outcome {
    if job.is_torrent() {
        return torrent(settings, job, stage).await;
    }
    let dir = settings.job_dir(job.id);
    let mut outcome = Outcome {
        par: "NONE",
        unpack: "NONE",
        moved: "NONE",
        dest: None,
        message: None,
    };
    let mut names = files_in(&dir);
    if names.is_empty() {
        outcome.par = "FAILURE";
        outcome.message = Some("Nothing could be downloaded".into());
    } else {
        // Scrambled names (the par2 files too) are put right first, by what is in the files.
        let folder = dir.clone();
        let renamed = tokio::task::spawn_blocking(move || names::restore(&folder)).await;
        if let Ok(renamed @ 1..) = renamed {
            tracing::info!("{}: {renamed} files got their real name", job.name);
            names = files_in(&dir);
        }
    }

    // A file that still has no extension has a scrambled name; a par2 repair may know the real one.
    let scrambled = names.iter().any(|name| extension(name).is_none());
    if outcome.message.is_none() && settings.par2 && (job.damaged || scrambled) {
        stage(if job.damaged {
            "Repairing"
        } else {
            "Verifying"
        });
        (outcome.par, outcome.message) =
            repair(&dir, &names, job.damaged, settings.par2_memory).await;
    } else if outcome.message.is_none() && job.damaged {
        outcome.par = "FAILURE";
        outcome.message = Some("Articles are missing or damaged and repair is switched off".into());
    }

    if outcome.par != "FAILURE" && settings.unpack {
        stage("Unpacking");
        let path = settings.nzb_path(job.id);
        let password = tokio::task::spawn_blocking(move || nzb::open(&path))
            .await
            .ok()
            .and_then(Result::ok)
            .and_then(|nzb| nzb.password);
        let joined = {
            let (dir, names) = (dir.clone(), files_in(&dir));
            tokio::task::spawn_blocking(move || join_split(&dir, &names)).await
        };
        if !matches!(joined, Ok(Ok(()))) {
            tracing::warn!("{}: the split files could not be joined", job.name);
        }
        let (status, message) = unpack(&dir, password.as_deref()).await;
        outcome.unpack = status;
        outcome.message = outcome.message.or(message);
    }

    if outcome.par == "FAILURE" || ["FAILURE", "PASSWORD"].contains(&outcome.unpack) {
        let _ = tokio::fs::remove_dir_all(&dir).await;
        return outcome;
    }

    stage("Moving");
    // With the archives still there (no unpacker installed), the recovery files stay as well.
    let left = files_in(&dir);
    let packed = left.iter().any(|name| is_rar_volume(name));
    for name in &left {
        if (!packed && nzb::is_par2(name)) || name.to_lowercase().ends_with(".sfv") {
            let _ = tokio::fs::remove_file(dir.join(name)).await;
        }
    }
    let _ = tokio::fs::remove_file(dir.join(STATE_FILE)).await;
    let dest = destination(settings, job);
    match move_to(dir.clone(), dest.clone()).await {
        Ok(()) => {
            outcome.moved = "SUCCESS";
            outcome.dest = Some(dest);
        }
        Err(error) => {
            outcome.moved = "FAILURE";
            outcome.message = Some(format!("Can't move to {}: {error}", dest.display()));
            let _ = tokio::fs::remove_dir_all(&dir).await;
        }
    }
    outcome
}

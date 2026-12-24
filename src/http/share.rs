//! The download links: `/d/<token>/file/<n>` for one file, `/d/<token>/all.tar` for everything.
//! Whoever has the link may download; the token in it can't be guessed.

use std::path::PathBuf;

use futures_util::stream;
use laravel::http::{Download, File, IntoResponse, Response, StatusCode};
use laravel::prelude::*;
use tokio::io::AsyncReadExt;

use super::web::{Fail, fail};
use crate::jobs::{self, Job};
use crate::tar;

async fn job(token: &str) -> Result<Job, Fail> {
    match jobs::by_token(token).await? {
        Some(job) if job.status == jobs::DONE => Ok(job),
        _ => fail(StatusCode::NOT_FOUND, "This link does not exist (any more)"),
    }
}

/// One file. The browser can resume it: range requests are answered.
pub async fn file(Params((token, index)): Params<(String, usize)>) -> Result<Response, Fail> {
    let job = job(&token).await?;
    let Some((path, _, full)) = jobs::result_files(&job).into_iter().nth(index) else {
        return fail(StatusCode::NOT_FOUND, "No such file");
    };
    let name = path.rsplit('/').next().unwrap_or(&path).to_string();
    Ok(File::download(full).name(name).into_response())
}

enum Step {
    /// The files still to send.
    Next(std::vec::IntoIter<(String, u64, PathBuf)>),
    /// A file being sent: bytes left, zero bytes to add after it.
    Content(
        std::vec::IntoIter<(String, u64, PathBuf)>,
        tokio::fs::File,
        u64,
        usize,
    ),
    Done,
}

/// Everything as one tar archive, made while it is sent: nothing is copied on disk first.
pub async fn all(Params(token): Params<String>) -> Result<Response, Fail> {
    let job = job(&token).await?;
    let files = jobs::result_files(&job);
    if files.is_empty() {
        return fail(StatusCode::NOT_FOUND, "There are no files");
    }
    let folder = job.name.clone();
    let chunks = stream::try_unfold(Step::Next(files.into_iter()), move |step| {
        let folder = folder.clone();
        async move {
            match step {
                Step::Next(mut files) => match files.next() {
                    None => Ok(Some((tar::END.to_vec(), Step::Done))),
                    Some((path, size, full)) => {
                        let file = tokio::fs::File::open(&full).await?;
                        let modified = file.metadata().await?.modified().ok();
                        let mtime = modified
                            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                            .map_or(0, |time| time.as_secs());
                        let header = tar::header(&format!("{folder}/{path}"), size, mtime);
                        Ok(Some((
                            header,
                            Step::Content(files, file, size, tar::padding(size)),
                        )))
                    }
                },
                Step::Content(files, _, 0, padding) => {
                    Ok(Some((vec![0; padding], Step::Next(files))))
                }
                Step::Content(files, mut file, left, padding) => {
                    let mut chunk = vec![0; left.min(1 << 18) as usize];
                    // Exactly the size the header promised, whatever happened to the file since.
                    file.read_exact(&mut chunk).await?;
                    let left = left - chunk.len() as u64;
                    Ok::<_, std::io::Error>(Some((
                        chunk,
                        Step::Content(files, file, left, padding),
                    )))
                }
                Step::Done => Ok(None),
            }
        }
    });
    Ok(Download::try_stream(format!("{}.tar", job.name), chunks).into_response())
}

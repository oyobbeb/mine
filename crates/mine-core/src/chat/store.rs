//! A chat session's files in `sessions/<id>/`: `raw.jsonl`, the child's exact stdout (the holder writes it), and
//! `transcript.jsonl`, one record `{"off":…,"item":{…}}` per item change. `off` is the `raw.jsonl` offset the change was
//! made at, so after a restart the daemon resumes reading `raw.jsonl` from the last record's offset.

use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::{Item, Transcript};

pub const RAW_FILE: &str = "raw.jsonl";
pub const TRANSCRIPT_FILE: &str = "transcript.jsonl";

#[derive(Serialize, Deserialize)]
struct Record<I> {
    off: u64,
    item: I,
}

/// Folds the transcript's records into a [`Transcript`], with the last good record's `off` (0 if none). Lines that don't
/// parse are skipped. A torn last line (a write cut short) is also cut off the file, so the next record starts a line.
///
/// No file is an empty transcript. Any other read error is returned, not taken as empty: rebuilding from `raw.jsonl` at 0 would
/// append the whole history again and record the requests answered in it as open, over their answers.
pub fn load(dir: &Path) -> Result<(Transcript, u64)> {
    let path = dir.join(TRANSCRIPT_FILE);
    let data = match fs::read(&path) {
        Ok(data) => data,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok((Transcript::default(), 0)),
        Err(e) => return Err(e).with_context(|| format!("Couldn't read {}", path.display())),
    };
    let good = data.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    if good < data.len() {
        let _ = OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|f| f.set_len(good as u64));
    }
    let mut transcript = Transcript::default();
    let mut off = 0;
    for line in data[..good].split(|&b| b == b'\n') {
        if let Ok(record) = serde_json::from_slice::<Record<Item>>(line) {
            transcript.apply(record.item);
            off = record.off;
        }
    }
    Ok((transcript, off))
}

/// Appends one record line per item, all at `off`, in a single `write_all`. The daemon passes every change one stdout line
/// made at once (`off` = that line's end), so a killed daemon can't leave the line half recorded (ruling P-R1).
pub fn append(dir: &Path, off: u64, items: &[Item]) -> Result<()> {
    let mut lines = Vec::new();
    for item in items {
        serde_json::to_writer(&mut lines, &Record { off, item })?;
        lines.push(b'\n');
    }
    let path = dir.join(TRANSCRIPT_FILE);
    // ponytail: opens the file per append; keep a handle if appends ever get frequent enough to matter.
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| f.write_all(&lines))
        .with_context(|| format!("Couldn't append to the transcript: {}", path.display()))
}

/// Bytes `[from, upto)` of `raw.jsonl`, or `[from, EOF)` without `upto`.
pub fn read_raw(dir: &Path, from: u64, upto: Option<u64>) -> Result<Vec<u8>> {
    let path = dir.join(RAW_FILE);
    let mut out = Vec::new();
    File::open(&path)
        .and_then(|mut f| {
            f.seek(SeekFrom::Start(from))?;
            f.take(upto.map_or(u64::MAX, |upto| upto.saturating_sub(from)))
                .read_to_end(&mut out)
        })
        .with_context(|| format!("Couldn't read {}", path.display()))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::Body;

    fn note(id: &str, ms: u64, text: &str) -> Item {
        Item {
            id: id.into(),
            parent: None,
            ms,
            body: Body::Note { text: text.into() },
        }
    }

    #[test]
    fn load_folds_records_and_skips_a_torn_tail() {
        let dir = tempfile::tempdir().unwrap();
        let (t, off) = load(dir.path()).unwrap();
        assert!(t.items().is_empty());
        assert_eq!(off, 0);

        append(dir.path(), 10, &[note("a", 1, "a")]).unwrap();
        append(dir.path(), 20, &[note("b", 2, "b")]).unwrap();
        let path = dir.path().join(TRANSCRIPT_FILE);
        let mut file = OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"not json\n").unwrap();
        append(dir.path(), 30, &[note("a", 9, "a'")]).unwrap();
        file.write_all(br#"{"off":40,"item":{"id":"c","#).unwrap();

        let (t, off) = load(dir.path()).unwrap();
        assert_eq!(t.items(), [note("a", 1, "a'"), note("b", 2, "b")]);
        assert_eq!(off, 30);

        // The torn tail is gone, so the next records land on lines of their own. One stdout line's changes go in one append.
        append(dir.path(), 50, &[note("c", 5, "c"), note("d", 5, "d")]).unwrap();
        let (t, off) = load(dir.path()).unwrap();
        assert_eq!(t.items().len(), 4);
        assert_eq!(off, 50);
    }

    /// Final review: a transcript that is there but can't be read is an error, never an empty transcript to rebuild.
    #[test]
    fn an_unreadable_transcript_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(TRANSCRIPT_FILE)).unwrap();
        assert!(load(dir.path()).is_err());
    }

    #[test]
    fn read_raw_returns_the_range() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(RAW_FILE), "abcdefg").unwrap();
        assert_eq!(read_raw(dir.path(), 2, Some(5)).unwrap(), b"cde");
        assert_eq!(read_raw(dir.path(), 2, None).unwrap(), b"cdefg");
    }
}

use super::*;
use weave_workspace::Workspace;

fn tabs(n: usize) -> Vec<TabId> {
    let mut workspace = Workspace::default();
    (0..n)
        .map(|i| {
            workspace
                .add(DocumentKind::Text, format!("t{i}"), None)
                .unwrap()
        })
        .collect()
}

fn bytes(content: &'static [u8]) -> Snapshot {
    Box::new(move || Ok(content.to_vec()))
}

#[test]
fn a_crashed_run_s_copies_are_found_by_the_next_run_and_a_clean_exit_leaves_none() {
    let root = tempfile::tempdir().unwrap();
    let ids = tabs(2);
    let now = Instant::now();
    let mut first = Recovery::open(root.path()).unwrap();
    first.copy(
        ids[0],
        DocumentKind::Text,
        "报告.docx",
        Some(Path::new("/docs/报告.docx")),
        bytes(b"one"),
        now,
    );
    first.copy(
        ids[1],
        DocumentKind::Spreadsheet,
        "表格1",
        None,
        bytes(b"two"),
        now,
    );
    first.flush();
    // While the first run is alive, another instance must not offer or delete its copies.
    let second = Recovery::open(root.path()).unwrap();
    assert!(second.found().is_empty());
    drop(second);
    first.crash();
    let mut next = Recovery::open(root.path()).unwrap();
    let mut found: Vec<_> = next
        .found()
        .iter()
        .map(|f| (f.manifest.title.clone(), std::fs::read(&f.file).unwrap()))
        .collect();
    found.sort();
    assert_eq!(
        found,
        [
            ("报告.docx".to_string(), b"one".to_vec()),
            ("表格1".to_string(), b"two".to_vec())
        ]
    );
    let docx = next
        .found()
        .iter()
        .find(|f| f.manifest.title == "报告.docx")
        .unwrap()
        .clone();
    assert_eq!(docx.manifest.document_kind(), Some(DocumentKind::Text));
    assert_eq!(
        docx.manifest.origin.as_deref(),
        Some(Path::new("/docs/报告.docx"))
    );
    assert_eq!(docx.file.extension().unwrap(), "docx");
    next.clear_found();
    let dir = next.dir().to_path_buf();
    drop(next);
    assert!(!dir.exists());
    // Only this run's folders ever existed; all are gone.
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}

#[test]
fn a_saved_or_closed_document_s_copy_is_removed() {
    let root = tempfile::tempdir().unwrap();
    let ids = tabs(2);
    let now = Instant::now();
    let mut run = Recovery::open(root.path()).unwrap();
    run.copy(ids[0], DocumentKind::Text, "a", None, bytes(b"a"), now);
    run.copy(ids[1], DocumentKind::Text, "b", None, bytes(b"b"), now);
    // Saved: no longer dirty.
    assert_eq!(run.due(ids[0], false, now, now), Err(None));
    // Closed: no longer open.
    run.retain(&[]);
    run.flush();
    let left: Vec<_> = std::fs::read_dir(run.dir())
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(left, [std::ffi::OsString::from(LOCK)]);
}

#[test]
fn copies_wait_for_a_pause_and_an_edit_and_are_spaced_out() {
    let root = tempfile::tempdir().unwrap();
    let id = tabs(1)[0];
    let mut run = Recovery::open(root.path()).unwrap();
    let start = Instant::now();
    // Never copied: due as soon as the person pauses.
    assert_eq!(run.due(id, true, start, start), Err(Some(IDLE)));
    let later = start + IDLE;
    assert_eq!(run.due(id, true, later, start), Ok(()));
    run.copy(id, DocumentKind::Text, "a", None, bytes(b"a"), later);
    run.flush();
    // Not edited since: nothing to do, however long.
    assert_eq!(run.due(id, true, later + INTERVAL * 3, start), Err(None));
    // Edited: waits out the interval since the last copy.
    run.touch(id);
    assert_eq!(
        run.due(id, true, later + IDLE, later),
        Err(Some(INTERVAL - IDLE))
    );
    assert_eq!(run.due(id, true, later + INTERVAL, later), Ok(()));
    // Clean documents are never copied.
    assert_eq!(run.due(id, false, later + INTERVAL, later), Err(None));
}

#[test]
fn slow_snapshots_keep_a_wakeup_and_do_not_queue_a_second_document() {
    for (success, edited) in [(true, true), (true, false), (false, false)] {
        let root = tempfile::tempdir().unwrap();
        let id = tabs(1)[0];
        let now = Instant::now();
        let mut run = Recovery::open(root.path()).unwrap();
        let (release, wait) = mpsc::channel();
        run.copy(
            id,
            DocumentKind::Text,
            "slow",
            None,
            Box::new(move || {
                wait.recv().unwrap();
                if success {
                    Ok(b"slow".to_vec())
                } else {
                    Err("disk full".into())
                }
            }),
            now,
        );
        if edited {
            run.touch(id);
        }
        let later = now + 2 * INTERVAL;
        let during = run.due(id, true, later, now);
        release.send(()).unwrap();
        run.flush();
        assert_eq!(during, Err(Some(IDLE)));
        assert_eq!(
            run.due(id, true, later, now),
            if edited || !success {
                Ok(())
            } else {
                Err(None)
            }
        );
    }
}

#[test]
fn an_unchanged_copy_is_not_written_again_and_failures_are_reported() {
    let root = tempfile::tempdir().unwrap();
    let id = tabs(1)[0];
    let now = Instant::now();
    let mut run = Recovery::open(root.path()).unwrap();
    run.copy(id, DocumentKind::Pdf, "a.pdf", None, bytes(b"same"), now);
    run.copy(
        id,
        DocumentKind::Pdf,
        "a.pdf",
        None,
        Box::new(|| Err("boom".into())),
        now,
    );
    run.flush();
    let manifest = run.dir().join(format!("{}.json", id.get()));
    let written = std::fs::metadata(&manifest).unwrap().modified().unwrap();
    run.copy(id, DocumentKind::Pdf, "a.pdf", None, bytes(b"same"), now);
    run.flush();
    assert_eq!(
        std::fs::metadata(&manifest).unwrap().modified().unwrap(),
        written
    );
    assert_eq!(run.take_errors(), ["a.pdf: boom"]);
}

#[test]
fn a_failed_copy_is_retried_after_the_interval_without_more_input() {
    let root = tempfile::tempdir().unwrap();
    let id = tabs(1)[0];
    let now = Instant::now();
    let mut run = Recovery::open(root.path()).unwrap();
    run.copy(
        id,
        DocumentKind::Text,
        "draft",
        None,
        Box::new(|| Err("full".into())),
        now,
    );
    run.flush();
    assert_eq!(run.take_errors(), ["draft: full"]);
    assert_eq!(run.due(id, true, now, now), Err(Some(INTERVAL)));
    assert_eq!(run.failures().collect::<Vec<_>>(), ["draft: full"]);
    assert_eq!(run.due(id, true, now + INTERVAL, now), Ok(()));
    run.copy(
        id,
        DocumentKind::Text,
        "draft",
        None,
        bytes(b"retry"),
        now + INTERVAL,
    );
    run.flush();
    assert!(run.take_errors().is_empty());
    assert_eq!(run.due(id, true, now + 2 * INTERVAL, now), Err(None));
    assert!(run.failures().next().is_none());
    run.crash();
    let next = Recovery::open(root.path()).unwrap();
    assert_eq!(std::fs::read(&next.found()[0].file).unwrap(), b"retry");
}

#[test]
fn recovery_failures_follow_only_the_affected_dirty_tabs() {
    let root = tempfile::tempdir().unwrap();
    let ids = tabs(2);
    let now = Instant::now();
    let mut run = Recovery::open(root.path()).unwrap();
    for (id, name) in ids.iter().zip(["one", "two"]) {
        run.copy(
            *id,
            DocumentKind::Text,
            name,
            None,
            Box::new(|| Err("no space".into())),
            now,
        );
    }
    run.flush();
    for &id in &ids {
        assert_eq!(run.due(id, true, now, now), Err(Some(INTERVAL)));
    }
    assert_eq!(run.failures().count(), 2);
    assert_eq!(run.due(ids[0], false, now, now), Err(None));
    assert_eq!(run.failures().collect::<Vec<_>>(), ["two: no space"]);
    run.retain(&[]);
    assert!(run.failures().next().is_none());
}

#[test]
fn only_one_instance_can_claim_a_crashed_run_at_a_time() {
    let root = tempfile::tempdir().unwrap();
    let mut run = Recovery::open(root.path()).unwrap();
    run.copy(
        tabs(1)[0],
        DocumentKind::Text,
        "draft",
        None,
        bytes(b"draft"),
        Instant::now(),
    );
    run.crash();
    let claimant = Recovery::open(root.path()).unwrap();
    assert_eq!(claimant.found().len(), 1);
    let mut other = Recovery::open(root.path()).unwrap();
    assert!(other.found().is_empty());
    other.clear_found();
    assert!(claimant.found()[0].file.is_file());
    drop(claimant);
    let next = Recovery::open(root.path()).unwrap();
    assert_eq!(next.found().len(), 1);
}

#[test]
fn unwinding_keeps_the_draft_and_a_broken_snapshot_does_not_kill_the_worker() {
    let root = tempfile::tempdir().unwrap();
    let ids = tabs(2);
    let outcome = std::panic::catch_unwind(|| {
        let mut run = Recovery::open(root.path()).unwrap();
        let now = Instant::now();
        run.copy(
            ids[0],
            DocumentKind::Text,
            "broken",
            None,
            Box::new(|| panic!("codec")),
            now,
        );
        run.copy(
            ids[1],
            DocumentKind::Text,
            "draft",
            None,
            bytes(b"draft"),
            now,
        );
        run.flush();
        assert_eq!(run.take_errors().len(), 1);
        panic!("application failure");
    });
    assert_eq!(
        outcome.unwrap_err().downcast_ref::<&str>(),
        Some(&"application failure")
    );
    let next = Recovery::open(root.path()).unwrap();
    assert_eq!(next.found().len(), 1);
    assert_eq!(std::fs::read(&next.found()[0].file).unwrap(), b"draft");
}

#[test]
fn incomplete_and_unrecognized_metadata_is_not_offered_or_deleted() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("run-1-1");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("7.json"),
        br#"{"kind":"text","title":"x","origin":null,"written_ms":1}"#,
    )
    .unwrap();
    std::fs::write(dir.join("8.json"), b"not json").unwrap();
    let mut run = Recovery::open(root.path()).unwrap();
    assert!(run.found().is_empty());
    run.clear_found();
    assert!(dir.join("7.json").is_file());
    assert_eq!(std::fs::read(dir.join("8.json")).unwrap(), b"not json");
}

#[test]
fn discard_is_limited_to_the_selected_unchanged_pairs() {
    let root = tempfile::tempdir().unwrap();
    let mut run = Recovery::open(root.path()).unwrap();
    for id in tabs(4) {
        run.copy(
            id,
            DocumentKind::PlainText,
            "same.txt",
            None,
            bytes(b"original"),
            Instant::now(),
        );
    }
    run.crash();
    let mut prompt = Recovery::open(root.path()).unwrap();
    let files: Vec<_> = prompt.found().iter().map(|d| d.file.clone()).collect();
    assert_eq!(files.len(), 4);
    std::fs::write(&files[2], b"replacement").unwrap();
    std::fs::write(files[3].with_extension("json"), b"private").unwrap();
    let failures = prompt.discard_selected(&[true, false, true, true]);
    assert_eq!(failures.len(), 2);
    assert!(!files[0].exists() && !files[0].with_extension("json").exists());
    assert_eq!(std::fs::read(&files[1]).unwrap(), b"original");
    assert!(files[1].with_extension("json").exists());
    assert_eq!(std::fs::read(&files[2]).unwrap(), b"replacement");
    assert_eq!(std::fs::read(&files[3]).unwrap(), b"original");
    assert_eq!(
        std::fs::read(files[3].with_extension("json")).unwrap(),
        b"private"
    );
    // Answering the prompt releases old run locks without waiting for exit.
    let next = Recovery::open(root.path()).unwrap();
    assert_eq!(next.found().len(), 2);
}

#[test]
fn identical_bytes_with_a_new_origin_refresh_the_manifest() {
    let root = tempfile::tempdir().unwrap();
    let id = tabs(1)[0];
    let mut run = Recovery::open(root.path()).unwrap();
    for name in ["draft.txt", "published.txt"] {
        run.copy(
            id,
            DocumentKind::PlainText,
            name,
            Some(Path::new(name)),
            bytes(b"same"),
            Instant::now(),
        );
    }
    run.crash();
    let next = Recovery::open(root.path()).unwrap();
    assert_eq!(next.found().len(), 1);
    assert_eq!(next.found()[0].manifest.title, "published.txt");
    assert_eq!(
        next.found()[0].manifest.origin.as_deref(),
        Some(Path::new("published.txt"))
    );
}

#[test]
fn clearing_drafts_keeps_unrelated_folders_and_files() {
    let root = tempfile::tempdir().unwrap();
    let unrelated = root.path().join("run-other");
    std::fs::create_dir(&unrelated).unwrap();
    std::fs::write(unrelated.join("42.json"), b"unrelated").unwrap();
    let mut run = Recovery::open(root.path()).unwrap();
    run.copy(
        tabs(1)[0],
        DocumentKind::PlainText,
        "test",
        None,
        bytes(b"test"),
        Instant::now(),
    );
    let extra = run.dir().join("user.json");
    std::fs::write(&extra, b"keep").unwrap();
    run.crash();
    let mut next = Recovery::open(root.path()).unwrap();
    let draft = next.found()[0].file.clone();
    next.clear_found();
    assert!(!draft.exists());
    assert_eq!(std::fs::read(extra).unwrap(), b"keep");
    assert_eq!(
        std::fs::read(unrelated.join("42.json")).unwrap(),
        b"unrelated"
    );
    assert!(!unrelated.join(LOCK).exists());
}

#[cfg(unix)]
#[test]
fn recovery_never_follows_links_to_a_draft_manifest_lock_or_directory() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    for (i, file) in ["1.txt", "1.json", LOCK, ""].iter().enumerate() {
        let mut run = Recovery::open(root.path()).unwrap();
        run.copy(
            tabs(1)[0],
            DocumentKind::PlainText,
            "test",
            None,
            bytes(b"draft"),
            Instant::now(),
        );
        let original = if file.is_empty() {
            run.dir().to_owned()
        } else {
            run.dir().join(file)
        };
        run.crash();
        let moved = outside.path().join(i.to_string());
        std::fs::rename(&original, &moved).unwrap();
        symlink(&moved, &original).unwrap();
        let mut next = Recovery::open(root.path()).unwrap();
        assert!(next.found().is_empty(), "{file}");
        next.clear_found();
        assert!(moved.exists());
        assert!(original.is_symlink());
    }
}

#[test]
fn old_and_new_locations_share_locks_and_keep_every_complete_copy() {
    let root = tempfile::tempdir().unwrap();
    let legacy = root.path().join("old");
    let current = root.path().join("new");
    let ids = tabs(3);
    let mut old = Recovery::open(&legacy).unwrap();
    let mut new = Recovery::open(&current).unwrap();
    old.copy(
        ids[0],
        DocumentKind::PlainText,
        "旧稿.txt",
        None,
        bytes(b"old"),
        Instant::now(),
    );
    new.copy(
        ids[1],
        DocumentKind::PlainText,
        "新稿.txt",
        None,
        bytes(b"new"),
        Instant::now(),
    );
    old.flush();
    new.flush();
    let both = || Recovery::open_with_previous(&current, Some(&legacy)).unwrap();
    assert!(both().found().is_empty());
    old.crash();
    new.crash();
    let mut next = both();
    assert_eq!(next.found().len(), 2);
    assert!(Recovery::open(&legacy).unwrap().found().is_empty());
    assert!(both().found().is_empty());
    let previous = next
        .found()
        .iter()
        .find(|e| e.manifest.title == "旧稿.txt")
        .unwrap()
        .clone();
    next.adopt(ids[2], &previous).unwrap();
    assert!(!previous.file.exists());
    next.crash();
    let mut recovered = both();
    assert_eq!(recovered.found().len(), 2);
    for entry in recovered.found() {
        assert!(entry.file.starts_with(&current));
        let expected = if entry.manifest.title == "旧稿.txt" {
            b"old"
        } else {
            b"new"
        };
        assert_eq!(std::fs::read(&entry.file).unwrap(), expected);
    }
    recovered.clear_found();
    assert!(both().found().is_empty());
}

#[test]
fn copying_a_manifest_does_not_clobber_an_existing_file() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("first.json");
    let dest = root.path().join("second.json");
    std::fs::write(&source, b"first").unwrap();
    std::fs::write(&dest, b"second").unwrap();
    assert!(copy_new(&source, &dest).is_err());
    assert_eq!(std::fs::read(&dest).unwrap(), b"second");
    assert_eq!(std::fs::read(&source).unwrap(), b"first");
    assert_eq!(root.path().read_dir().unwrap().count(), 2);
}

#[test]
fn normal_exit_only_removes_the_draft_format_owned_by_its_tab() {
    let root = tempfile::tempdir().unwrap();
    let id = tabs(1)[0];
    let mut run = Recovery::open(root.path()).unwrap();
    let dir = run.dir().to_owned();
    let same_id = dir.join(format!("{}.xlsx", id.get()));
    let notes = dir.join("other").join("notes.txt");
    std::fs::create_dir(dir.join("other")).unwrap();
    std::fs::write(&notes, b"keep notes").unwrap();
    std::fs::write(&same_id, b"keep workbook").unwrap();
    run.copy(
        id,
        DocumentKind::PlainText,
        "a.txt",
        None,
        bytes(b"draft"),
        Instant::now(),
    );
    // Deliberately leave the write pending. Its removal must run afterwards.
    drop(run);
    assert!(!dir.join(format!("{}.txt", id.get())).exists());
    assert!(!dir.join(format!("{}.json", id.get())).exists());
    assert!(!dir.join(LOCK).exists());
    assert_eq!(std::fs::read(notes).unwrap(), b"keep notes");
    assert_eq!(std::fs::read(same_id).unwrap(), b"keep workbook");
}

#[test]
fn a_replacement_with_the_same_time_and_size_cannot_be_restored_or_discarded_unseen() {
    let root = tempfile::tempdir().unwrap();
    let mut run = Recovery::open(root.path()).unwrap();
    let tab = tabs(1)[0];
    run.copy(
        tab,
        DocumentKind::PlainText,
        "notes.txt",
        None,
        bytes(b"old"),
        Instant::now(),
    );
    run.crash();
    let mut prompt = Recovery::open(root.path()).unwrap();
    let draft = prompt.found()[0].clone();
    let old_time = draft.file.metadata().unwrap().modified().unwrap();
    let mut other = tempfile::NamedTempFile::new_in(draft.file.parent().unwrap()).unwrap();
    other.write_all(b"new").unwrap();
    other.as_file().set_modified(old_time).unwrap();
    drop(other.persist(&draft.file).unwrap());
    assert_eq!(draft.file.metadata().unwrap().modified().unwrap(), old_time);
    assert!(!draft.unchanged());
    assert!(prompt.adopt(tab, &draft).is_err());
    assert_eq!(prompt.discard_selected(&[true]).len(), 1);
    assert_eq!(std::fs::read(&draft.file).unwrap(), b"new");
    assert!(draft.file.with_extension("json").exists());
    let next = Recovery::open(root.path()).unwrap();
    assert_eq!(next.found().len(), 1);
    assert!(next.found()[0].unchanged());
}

#[test]
fn replacing_only_the_manifest_also_invalidates_the_prompt() {
    let root = tempfile::tempdir().unwrap();
    let mut run = Recovery::open(root.path()).unwrap();
    run.copy(
        tabs(1)[0],
        DocumentKind::PlainText,
        "same.txt",
        None,
        bytes(b"draft"),
        Instant::now(),
    );
    run.crash();
    let mut prompt = Recovery::open(root.path()).unwrap();
    let draft = prompt.found()[0].clone();
    let path = draft.file.with_extension("json");
    let mut other = tempfile::NamedTempFile::new_in(path.parent().unwrap()).unwrap();
    other.write_all(&std::fs::read(&path).unwrap()).unwrap();
    other
        .as_file()
        .set_modified(path.metadata().unwrap().modified().unwrap())
        .unwrap();
    drop(other.persist(&path).unwrap());
    assert!(!draft.unchanged());
    assert_eq!(prompt.discard_selected(&[true]).len(), 1);
    assert!(path.is_file() && draft.file.is_file());
}

//! Put a second writer between encoding and publication deterministically.
//! No sleeps or assumptions about disk or machine speed.
use super::*;
use serde_json::json;
use std::fs;
use weave_workspace::DocumentKind;

const EXTERNAL: &[u8] = b"version from another writer";

fn edit(host: &mut Host, id: TabId) {
    let editor = &mut host.documents.get_mut(&id).unwrap().editor;
    match editor {
        Editor::Word(_) => editor
            .command("text.insert", json!({"text":"local"}))
            .unwrap(),
        Editor::Sheet(_) => editor
            .command("cell.set", json!({"cell":"A1","input":"local"}))
            .unwrap(),
        Editor::Slides(_) => editor
            .command("slide.new", json!({"title":"local"}))
            .unwrap(),
        Editor::Pdf(_) => editor.command("page.rotate", json!({})).unwrap(),
        Editor::TextFile(a) => {
            a.apply(local_edit());
            json!(null)
        }
        Editor::Rich(a) => {
            a.apply(local_edit());
            json!(null)
        }
    };
    host.sync_dirty();
    assert!(host.dirty(id));
}

fn local_edit() -> weave_text_editor::edit::Edit {
    weave_text_editor::edit::Edit {
        range: 0..0,
        text: "local".into(),
        selection: weave_text_editor::edit::Selection::caret(5),
    }
}

fn change_during_save(
    action: impl FnOnce(&Path) + Send + Sync + 'static,
) -> impl FnOnce(&mut Editor, &Path, SaveWriter) -> Result<(), String> {
    move |editor, destination, publish| {
        editor.save_with(
            destination,
            Box::new(move |path, bytes| {
                assert!(!bytes.is_empty());
                action(path);
                publish(path, bytes)
            }),
        )
    }
}

#[test]
fn all_editors_reject_a_late_overwrite_keep_their_save_point_and_accept_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    for kind in [
        DocumentKind::Text,
        DocumentKind::Spreadsheet,
        DocumentKind::Presentation,
        DocumentKind::Pdf,
        DocumentKind::Markdown,
        DocumentKind::PlainText,
        DocumentKind::RichText,
    ] {
        let path = dir
            .path()
            .canonicalize()
            .unwrap()
            .join(format!("late.{}", extension(kind)));
        let mut host = Host::default();
        let id = host.new_document(kind).unwrap();
        host.save_as(id, &path).unwrap();
        let previous = host.documents[&id].disk.clone();
        edit(&mut host, id);
        let saved = host
            .save_using(
                id,
                &path,
                None,
                change_during_save(|p| fs::write(p, EXTERNAL).unwrap()),
            )
            .unwrap();
        let SaveOutcome::Conflict(prompt) = saved else {
            panic!("{kind:?} ignored a changed destination")
        };
        assert_eq!(
            prompt.change,
            DiskChange::Modified(DiskVersion::read(&path).unwrap())
        );
        assert_eq!(fs::read(&path).unwrap(), EXTERNAL);
        assert_eq!(host.documents[&id].disk, previous);
        assert_eq!(host.path(id), Some(path.as_path()));
        assert!(
            host.dirty(id) && host.documents[&id].editor.dirty(),
            "{kind:?}"
        );
        assert!(matches!(
            host.checked_save(id, &path, Some(&prompt)).unwrap(),
            SaveOutcome::Saved
        ));
        assert_eq!(
            host.documents[&id].disk,
            Some(DiskVersion::read(&path).unwrap())
        );
        assert!(!host.dirty(id));
        assert_ne!(fs::read(&path).unwrap(), EXTERNAL);
        let mut fresh = Host::default();
        fresh
            .open(&path)
            .expect("the retry produced a readable document");
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 7);
}

#[test]
fn a_lock_already_held_when_saving_never_prompts_for_an_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("占用.txt");
    fs::write(&path, b"old").unwrap();
    let mut host = Host::default();
    let id = host.open(&path).unwrap();
    edit(&mut host, id);
    let holder = DiskVersion::before_replace(&path).unwrap();
    match host.checked_save(id, &path, None) {
        Err(message) => {
            assert!(message.contains(tr("其他程序正在使用此文件，请稍后重试或另存为副本。")))
        }
        Ok(_) => panic!("an active file lock must block an ordinary save"),
    }
    assert!(host.dirty(id));
    drop(holder);
    assert_eq!(fs::read(&path).unwrap(), b"old");
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    host.save_as(id, &path).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"localold");
    assert!(!host.dirty(id));
}

#[test]
fn a_writer_during_encoding_keeps_the_tab_dirty_until_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("busy.txt");
    fs::write(&path, b"old").unwrap();
    let mut host = Host::default();
    let id = host.open(&path).unwrap();
    edit(&mut host, id);
    let result = host.save_using(id, &path, None, |editor, dest, publish| {
        let _other_writer = DiskVersion::before_replace(dest).unwrap();
        editor.save_with(dest, publish)
    });
    assert!(result.is_err());
    assert!(host.dirty(id));
    assert_eq!(fs::read(&path).unwrap(), b"old");
    assert_eq!(dir.path().read_dir().unwrap().count(), 1);
    host.save_as(id, &path).unwrap();
    assert!(!host.dirty(id));
    assert_eq!(fs::read(&path).unwrap(), b"localold");
}

#[test]
fn text_versions_describe_the_source_bytes_before_decoding() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = b"\xef\xbb\xbfline one\r\nline two\n";
    let mut host = Host::default();
    for name in ["text.md", "script.py", "site.html"] {
        let file = dir.path().join(name);
        fs::write(&file, bytes).unwrap();
        let id = host.open(&file).unwrap();
        assert!(!host.dirty(id));
        assert_eq!(
            host.documents[&id].disk,
            Some(DiskVersion::read(&file).unwrap())
        );
        host.save_as(id, &file).unwrap();
        assert_eq!(fs::read(&file).unwrap(), bytes);
    }
}

#[test]
fn the_text_size_limit_applies_before_the_version_read() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = Host::default();
    for name in ["article.md", "script.js", "report.html"] {
        let path = dir.path().join(name);
        fs::File::create(&path)
            .unwrap()
            .set_len(weave_text_editor::file::MAX_BYTES as u64 + 1)
            .unwrap();
        let err = host.open(&path).unwrap_err();
        assert!(err.contains("64 MB"), "{err}");
        assert!(host.documents.is_empty());
    }
}

#[test]
fn a_version_written_immediately_after_saving_cannot_become_the_tabs_baseline() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new.txt");
    let mut host = Host::default();
    let id = host.new_document(DocumentKind::PlainText).unwrap();
    edit(&mut host, id);
    let saved = host
        .save_using(id, &path, None, |editor, target, write| {
            editor.save_with(target, write)?;
            fs::write(target, EXTERNAL).unwrap();
            Ok(())
        })
        .unwrap();
    assert!(matches!(saved, SaveOutcome::Saved));
    let path = path.canonicalize().unwrap();
    assert_eq!(
        host.documents[&id].disk,
        Some(DiskVersion::from_bytes(&path, b"local"))
    );
    edit(&mut host, id);
    assert!(matches!(
        host.checked_save(id, &path, None).unwrap(),
        SaveOutcome::Conflict(_)
    ));
    assert_eq!(fs::read(&path).unwrap(), EXTERNAL);
}

#[test]
fn concurrent_creation_or_change_during_save_as_keeps_both_files_and_the_original_tab() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original.txt");
    let copy = dir.path().join("copy.txt");
    fs::write(&original, b"on disk").unwrap();
    let mut host = Host::default();
    let id = host.open(&original).unwrap();
    edit(&mut host, id);
    for bytes in [b"one".as_slice(), b"two"] {
        assert!(
            host.save_using(
                id,
                &copy,
                None,
                change_during_save(move |path| fs::write(path, bytes).unwrap())
            )
            .is_err()
        );
        assert_eq!(fs::read(&copy).unwrap(), bytes);
        assert_eq!(fs::read(&original).unwrap(), b"on disk");
        assert!(host.dirty(id));
        assert_eq!(
            host.path(id),
            Some(original.canonicalize().unwrap().as_path())
        );
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn disappearance_after_confirmation_requires_fresh_consent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("original.txt");
    fs::write(&path, b"on disk").unwrap();
    let mut host = Host::default();
    let id = host.open(&path).unwrap();
    edit(&mut host, id);
    fs::write(&path, EXTERNAL).unwrap();
    let SaveOutcome::Conflict(first) = host.checked_save(id, &path, None).unwrap() else {
        panic!("missing first prompt")
    };
    let result = host
        .save_using(
            id,
            &path,
            Some(&first),
            change_during_save(|p| fs::remove_file(p).unwrap()),
        )
        .unwrap();
    let SaveOutcome::Conflict(second) = result else {
        panic!("missing recreation prompt")
    };
    assert_eq!(second.change, DiskChange::Missing);
    assert!(!path.exists() && host.dirty(id));
    let result = host
        .save_using(
            id,
            &path,
            Some(&second),
            change_during_save(|p| fs::write(p, b"other").unwrap()),
        )
        .unwrap();
    assert!(matches!(
        result,
        SaveOutcome::Conflict(SaveConflict {
            change: DiskChange::Modified(_),
            ..
        })
    ));
    assert_eq!(fs::read(&path).unwrap(), b"other");
    assert!(host.dirty(id));
}

#[test]
fn a_workbook_save_never_deletes_another_writers_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.xlsx");
    let sibling = dir.path().join("book.xlsx.sctmp");
    fs::write(&sibling, EXTERNAL).unwrap();
    assert!(gridcraft_engine::io::write_file(path.to_str().unwrap(), b"not written").is_err());
    assert_eq!(fs::read(&sibling).unwrap(), EXTERNAL);
    let mut host = Host::default();
    let id = host.new_document(DocumentKind::Spreadsheet).unwrap();
    edit(&mut host, id);
    host.save_as(id, &path).unwrap();
    assert_eq!(fs::read(&sibling).unwrap(), EXTERNAL);
    assert!(path.is_file());
    assert!(!host.dirty(id));
}

#[cfg(unix)]
#[test]
fn retargeting_a_save_as_link_during_encoding_refuses_both_destinations() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let link = dir.path().join("target.txt");
    let first = dir.path().join("a.txt");
    let second = dir.path().join("b.txt");
    fs::write(&first, EXTERNAL).unwrap();
    fs::write(&second, EXTERNAL).unwrap();
    symlink(&first, &link).unwrap();
    let mut host = Host::default();
    let id = host.new_document(DocumentKind::PlainText).unwrap();
    edit(&mut host, id);
    let requested = link.clone();
    let other = second.clone();
    let result = host.save_using(
        id,
        &link,
        None,
        change_during_save(move |_| {
            fs::remove_file(&requested).unwrap();
            symlink(&other, &requested).unwrap();
        }),
    );
    assert!(result.is_err() && host.dirty(id));
    assert_eq!(fs::read(first).unwrap(), EXTERNAL);
    assert_eq!(fs::read(second).unwrap(), EXTERNAL);
    assert!(link.is_symlink());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
}

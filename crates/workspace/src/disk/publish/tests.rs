use super::*;

fn stage(target: &Path) -> StagedFile {
    let next = StagedFile::new(target.parent().unwrap(), target).unwrap();
    fs::write(next.path(), b"mine").unwrap();
    next
}

#[test]
fn only_new_names_are_available_without_an_overwrite_check() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("doc.txt");
    stage(&target).create(&target).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"mine");
    fs::write(&target, b"them").unwrap();
    let error = stage(&target).create(&target).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&target).unwrap(), b"them");
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn replacing_a_verified_file_preserves_only_the_new_version() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["报价单.txt", "previous", "previous.bak"] {
        let target = dir.path().join(name);
        fs::write(&target, b"base").unwrap();
        let check = DiskVersion::before_replace(&target).unwrap();
        let output = stage(&target);
        let written = DiskVersion::read(output.path()).unwrap();
        output.replace(check, &written).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"mine");
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3);
}

#[test]
fn unsupported_exchange_rechecks_the_destination_before_renaming() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("doc.txt");
    for change in [true, false] {
        fs::write(&target, b"base").unwrap();
        let check = DiskVersion::before_replace(&target).unwrap();
        let output = stage(&target);
        let written = DiskVersion::read(output.path()).unwrap();
        let result = output.replace_using(check, &written, |path, _, _| {
            if change {
                fs::write(path, b"a late edit").unwrap()
            }
            Err(io::ErrorKind::Unsupported.into())
        });
        if change {
            assert!(matches!(result, Err(PublishError::Changed)));
            assert_eq!(fs::read(&target).unwrap(), b"a late edit");
        } else {
            result.unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"mine");
        }
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[cfg(any(windows, target_os = "linux", target_vendor = "apple"))]
#[test]
fn a_late_exchange_rolls_back_or_keeps_every_external_version() {
    #[derive(Debug, PartialEq, Eq, Clone, Copy)]
    enum Race {
        AfterCheck,
        InPlace,
        AfterExchange,
        DuringRollback,
        EditDuringRollback,
        RollbackFails,
    }
    use Race::*;
    for race in [
        AfterCheck,
        InPlace,
        AfterExchange,
        DuringRollback,
        EditDuringRollback,
        RollbackFails,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("原件.txt");
        fs::write(&path, b"base").unwrap();
        let time = path.metadata().unwrap().modified().unwrap();
        let pending = |name: &str, text: &[u8]| {
            let p = dir.path().join(name);
            fs::write(&p, text).unwrap();
            fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(time)
                .unwrap();
            p
        };
        let other = pending("other", b"them");
        let third = pending("third", b"last");
        let output = stage(&path);
        let staged = output.dir.path().to_path_buf();
        let check = DiskVersion::before_replace(&path).unwrap();
        let mut calls = 0;
        let written = DiskVersion::read(output.path()).unwrap();
        let result = output.replace_using(check, &written, |target, incoming, backup| {
            calls += 1;
            if calls == 1 {
                // Substitute a different file after every path, permission
                // and content check. Its size and modification time match.
                if race == InPlace {
                    // A client ignoring the advisory lock can also edit the
                    // same inode and put back the original modification time.
                    pending("原件.txt", b"them");
                } else {
                    fs::rename(&other, target).unwrap();
                }
                assert_eq!(target.metadata().unwrap().modified().unwrap(), time);
                exchange(target, incoming, backup)?;
                if race == AfterExchange {
                    fs::rename(&third, target).unwrap();
                }
                return Ok(());
            }
            if race == DuringRollback {
                fs::rename(&third, target).unwrap();
            }
            if race == EditDuringRollback {
                let time = target.metadata().unwrap().modified().unwrap();
                fs::write(target, b"last").unwrap();
                fs::File::options()
                    .write(true)
                    .open(target)
                    .unwrap()
                    .set_modified(time)
                    .unwrap();
            }
            if race == RollbackFails {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            exchange(target, incoming, backup)
        });
        if matches!(race, AfterCheck | InPlace) {
            assert!(
                matches!(result, Err(PublishError::Changed)),
                "{race:?} {result:?}"
            );
            assert_eq!(calls, 2);
            assert_eq!(fs::read(&path).unwrap(), b"them");
            assert!(!staged.exists());
        } else {
            assert!(
                matches!(result, Err(PublishError::Retained(ref dir)) if *dir == staged),
                "{race:?} {result:?}"
            );
            let retained: Vec<_> = fs::read_dir(&staged)
                .unwrap()
                .map(|entry| fs::read(entry.unwrap().path()).unwrap())
                .collect();
            let actual = fs::read(&path).unwrap();
            match race {
                AfterExchange => {
                    assert_eq!(calls, 1);
                    assert_eq!(actual, b"last");
                    assert_eq!(retained, [b"them"]);
                }
                DuringRollback | EditDuringRollback => {
                    assert_eq!(actual, b"them");
                    assert_eq!(retained, [b"last"]);
                }
                RollbackFails => {
                    assert_eq!(actual, b"mine");
                    assert_eq!(retained, [b"them"]);
                }
                AfterCheck | InPlace => unreachable!(),
            }
        }
    }
}

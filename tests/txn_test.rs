//! The mask's write path: policy, atomic transactions, journal and undo,
//! concurrency, dry runs, read-only mode. Each test reproduces a failure an
//! adversarial review found.

use std::fs;
use std::path::{Path, PathBuf};

use codeline::Mask;

fn fixture(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("codeline-txn-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn write(root: &Path, rel: &str, content: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap()
}

#[test]
fn writes_into_git_codeline_hidden_and_ignored_paths_are_refused() {
    let root = fixture("policy");
    write(&root, "a.py", "def f():\n    return 1\n");
    write(&root, ".gitignore", "secret.txt\n");
    write(&root, "secret.txt", "TOKEN=1\n");
    fs::create_dir_all(root.join(".git")).unwrap();
    write(&root, ".git/config", "[core]\n");
    let mut mask = Mask::open(&root).unwrap();
    for target in [".git/config", ".git/hooks/pre-commit", ".codeline/x.py", ".github/workflows/ci.yml", ".env", "secret.txt", "sub/.hidden.py"] {
        let r = mask.add_symbol(target, "x = 1", "end");
        assert!(r.is_err(), "write to {target} must be refused");
    }
    assert_eq!(read(&root, ".git/config"), "[core]\n");
    assert!(!root.join(".env").exists());
    assert_eq!(read(&root, "secret.txt"), "TOKEN=1\n");
}

#[test]
fn unindexed_files_cannot_be_probed_through_edit_errors() {
    let root = fixture("probe");
    write(&root, "a.py", "def f():\n    return 1\n");
    write(&root, ".gitignore", ".env\n");
    write(&root, ".env", "SECRET_KEY=hunter2\n");
    let mut mask = Mask::open(&root).unwrap();
    let hit = mask.owner_of_text(".env", "SECRET_KEY=h").unwrap_err().to_string();
    let miss = mask.owner_of_text(".env", "SECRET_KEY=x").unwrap_err().to_string();
    assert_eq!(hit, miss, "error must not depend on the file's content");
}

#[test]
#[cfg(unix)]
fn a_failed_multi_file_rename_changes_nothing_and_undo_stays_consistent() {
    use std::os::unix::fs::PermissionsExt;
    let root = fixture("atomic");
    write(&root, "a.py", "def foo():\n    return 1\n\ndef other():\n    return 2\n");
    write(&root, "sub/c.py", "from a import foo\n\ndef g():\n    return foo()\n");
    let mut mask = Mask::open(&root).unwrap();
    // An earlier successful edit, so undo has something to protect.
    mask.edit("other", "return 2", "return 3", None).unwrap();
    let a_before = read(&root, "a.py");
    fs::set_permissions(root.join("sub"), fs::Permissions::from_mode(0o555)).unwrap();
    let r = mask.rename("foo", "foo2");
    fs::set_permissions(root.join("sub"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(r.is_err(), "rename must fail when a file cannot be written");
    assert_eq!(read(&root, "a.py"), a_before, "no file may change when the transaction fails");
    assert!(read(&root, "sub/c.py").contains("foo()"));
    // The earlier edit is still undoable.
    mask.undo().unwrap();
    assert!(read(&root, "a.py").contains("return 2"));
}

#[test]
#[cfg(unix)]
fn a_symlinked_target_file_is_never_written_through() {
    let root = fixture("symlink");
    let outside = fixture("symlink-outside");
    write(&outside, "victim.py", "x = 1\n");
    write(&root, "a.py", "def f():\n    return 1\n");
    std::os::unix::fs::symlink(outside.join("victim.py"), root.join("link.py")).unwrap();
    let mut mask = Mask::open(&root).unwrap();
    assert!(mask.add_symbol("link.py", "y = 2", "end").is_err());
    assert_eq!(read(&outside, "victim.py"), "x = 1\n");
}

#[test]
fn undo_steps_back_through_history_and_never_clobbers_later_changes() {
    let root = fixture("undo");
    write(&root, "a.py", "def f():\n    return 1\n");
    let mut mask = Mask::open(&root).unwrap();
    mask.edit("f", "return 1", "return 2", None).unwrap();
    mask.edit("f", "return 2", "return 3", None).unwrap();
    mask.edit("f", "return 3", "return 4", None).unwrap();
    assert_eq!(mask.history(10).len(), 3);
    mask.undo_steps(2).unwrap();
    assert!(read(&root, "a.py").contains("return 2"));
    // An outside change: undo must refuse, not overwrite it.
    write(&root, "a.py", "def f():\n    return 2\n# USER WORK\n");
    assert!(mask.undo().is_err());
    assert!(read(&root, "a.py").contains("# USER WORK"));
}

#[test]
fn undo_survives_a_restart() {
    let root = fixture("undo-restart");
    write(&root, "a.py", "def f():\n    return 1\n");
    {
        let mut mask = Mask::open(&root).unwrap();
        mask.edit("f", "return 1", "return 9", None).unwrap();
    }
    let mut mask = Mask::open(&root).unwrap();
    mask.undo().unwrap();
    assert!(read(&root, "a.py").contains("return 1"));
}

#[test]
fn a_concurrent_edit_from_another_process_is_not_overwritten() {
    let root = fixture("race");
    write(&root, "a.py", "def fa():\n    return 1\n\ndef fb():\n    return 1\n");
    let mut a = Mask::open(&root).unwrap();
    let mut b = Mask::open(&root).unwrap();
    // Both have indexed the file; b writes first.
    b.edit("fb", "return 1", "return 2", None).unwrap();
    // a's edit is computed from the bytes it reads now, so it keeps b's change.
    a.edit("fa", "return 1", "return 5", None).unwrap();
    let text = read(&root, "a.py");
    assert!(text.contains("return 5") && text.contains("return 2"), "{text}");
}

#[test]
fn dry_run_writes_nothing_and_returns_a_diff() {
    let root = fixture("dry");
    write(&root, "a.py", "def f():\n    return 1\n");
    let mut mask = Mask::open(&root).unwrap();
    mask.set_dry_run(true);
    mask.edit("f", "return 1", "return 2", None).unwrap();
    mask.set_dry_run(false);
    let diff = mask.take_diff().unwrap();
    assert!(diff.contains("-    return 1") && diff.contains("+    return 2"), "{diff}");
    assert!(read(&root, "a.py").contains("return 1"));
    assert!(mask.history(10).is_empty());
}

#[test]
fn read_only_mode_refuses_every_write() {
    let root = fixture("ro");
    write(&root, "a.py", "def f():\n    return 1\n");
    let mut mask = Mask::open(&root).unwrap();
    mask.set_read_only(true);
    assert!(mask.edit("f", "return 1", "return 2", None).is_err());
    assert!(mask.add_symbol("b.py", "x = 1", "end").is_err());
    assert!(mask.rename("f", "g").is_err());
    assert!(read(&root, "a.py").contains("return 1"));
    assert!(!root.join("b.py").exists());
}

#[test]
fn add_symbol_refuses_nested_and_unknown_anchors_and_binary_files() {
    let root = fixture("add");
    write(&root, "a.py", "class A:\n    def m1(self):\n        return 1\n\n    def m2(self):\n        return 2\n");
    fs::write(root.join("img.png"), [0x89, b'P', b'N', b'G', 0, 1, 2, 3, 0xff, 0xfe]).unwrap();
    let mut mask = Mask::open(&root).unwrap();
    assert!(mask.add_symbol("a.py", "def z():\n    return 9", "after:A.m1").is_err());
    assert!(mask.add_symbol("a.py", "def z():\n    return 9", "bogus").is_err());
    assert!(mask.add_symbol("img.png", "x = 1", "end").is_err());
    assert_eq!(fs::read(root.join("img.png")).unwrap().len(), 10);
    mask.add_symbol("a.py", "def z():\n    return 9", "after:A").unwrap();
    assert!(read(&root, "a.py").contains("def m2"));
}

#[test]
fn crlf_files_keep_crlf_and_edit_by_text_finds_later_lines() {
    let root = fixture("crlf");
    let src: String = (0..12).map(|i| format!("def f{i}():\r\n    return {i}\r\n\r\n")).collect();
    write(&root, "crlf.py", &src);
    let mut mask = Mask::open(&root).unwrap();
    let owner = mask.owner_of_text("crlf.py", "return 11").unwrap();
    assert!(owner.ends_with("fn:f11"), "{owner}");
    mask.edit(&owner, "return 11", "x = 11\n    return x", None).unwrap();
    mask.add_symbol("crlf.py", "def g():\n    return 0", "end").unwrap();
    let bytes = fs::read(root.join("crlf.py")).unwrap();
    let lone_lf = bytes.windows(2).enumerate().any(|(i, w)| w[1] == b'\n' && w[0] != b'\r' && i > 0)
        || bytes.first() == Some(&b'\n');
    assert!(!lone_lf, "mixed line endings written");
}

#[test]
fn a_catastrophic_grep_pattern_is_bounded() {
    let root = fixture("redos");
    let body: String = (0..3000).map(|i| format!("x_{i} = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'\n")).collect();
    write(&root, "big.py", &body);
    let mut mask = Mask::open(&root).unwrap();
    let t = std::time::Instant::now();
    let _ = mask.grep(r"(?:[\w\W]{1,60}){1,60}Q", None, 10);
    assert!(t.elapsed() < std::time::Duration::from_secs(15), "grep ran {:?}", t.elapsed());
}

#[test]
fn an_interrupted_transaction_is_rolled_back_before_the_next_write() {
    let root = fixture("recover");
    write(&root, "a.py", "def f():\n    return 1\n\ndef g():\n    return 0\n");
    {
        let mut mask = Mask::open(&root).unwrap();
        mask.edit("f", "return 1", "return 2", None).unwrap();
    }
    // A crash before the entry was marked done leaves it pending (signed).
    let journal = codeline::txn::Journal::open(&root, true);
    let seq = journal.entries().last().unwrap().seq;
    journal.set_state(seq, "pending").unwrap();
    let mut mask = Mask::open(&root).unwrap();
    assert!(read(&root, "a.py").contains("return 2"), "opening must not change files");
    mask.edit("g", "return 0", "return 7", None).unwrap();
    let text = read(&root, "a.py");
    assert!(text.contains("return 1") && text.contains("return 7"), "{text}");
}

#[test]
fn a_planted_or_tampered_journal_is_never_replayed() {
    let root = fixture("planted");
    write(&root, "a.py", "def f():\n    return 1\n");
    write(&root, "important.py", "KEEP = 1\n");
    let d = root.join(".codeline/journal/00000001");
    fs::create_dir_all(&d).unwrap();
    let hash = |b: &[u8]| blake3::hash(b).to_hex().to_string();
    fs::write(d.join("0.before"), "OVERWRITTEN\n").unwrap();
    let meta = format!(
        r#"{{"seq":1,"time":0,"label":"x","state":"pending","session":"s","mac":"00","files":[{{"file":"a.py","before":"{}","after":"{}"}},{{"file":"important.py","before":null,"after":"{}"}}]}}"#,
        hash(b"OVERWRITTEN\n"),
        hash(&fs::read(root.join("a.py")).unwrap()),
        hash(b"KEEP = 1\n")
    );
    fs::write(d.join("meta.json"), meta).unwrap();
    let mut mask = Mask::open(&root).unwrap();
    write(&root, "b.py", "def h():\n    return 0\n");
    mask.sync().unwrap();
    mask.edit("h", "return 0", "return 1", None).unwrap(); // triggers recovery
    assert!(read(&root, "a.py").contains("return 1"));
    assert!(root.join("important.py").exists());
    assert!(mask.undo().is_ok()); // only the real edit is undoable
    assert!(read(&root, "b.py").contains("return 0"));
    assert!(mask.undo().is_err());
}

#[test]
fn a_read_only_server_changes_nothing_on_open() {
    let root = fixture("ro-open");
    write(&root, "a.py", "def f():\n    return 1\n");
    {
        let mut mask = Mask::open(&root).unwrap();
        mask.edit("f", "return 1", "return 2", None).unwrap();
    }
    let journal = codeline::txn::Journal::open(&root, true);
    let seq = journal.entries().last().unwrap().seq;
    journal.set_state(seq, "pending").unwrap();
    let mut mask = Mask::open(&root).unwrap();
    mask.set_read_only(true);
    let _ = mask.read("f");
    assert!(mask.undo().is_err());
    assert!(read(&root, "a.py").contains("return 2"));
}

#[test]
#[cfg(unix)]
fn symlinked_directories_cannot_reach_protected_paths() {
    let root = fixture("symdir");
    write(&root, "a.py", "def f():\n    return 1\n");
    fs::create_dir_all(root.join(".git/hooks")).unwrap();
    fs::create_dir_all(root.join(".github")).unwrap();
    std::os::unix::fs::symlink(root.join(".git"), root.join("gitdir")).unwrap();
    std::os::unix::fs::symlink(root.join(".github"), root.join("gh")).unwrap();
    std::os::unix::fs::symlink(root.join(".codeline"), root.join("cl")).unwrap();
    let mut mask = Mask::open(&root).unwrap();
    for target in ["gitdir/hooks/pre-commit", "gitdir/config", "gh/workflows/x.yml", "cl/journal/00000099/meta.json"] {
        assert!(mask.add_symbol(target, "x = 1", "end").is_err(), "{target} must be refused");
    }
    assert!(!root.join(".git/hooks/pre-commit").exists());
}

#[test]
fn undo_reverts_this_sessions_edit_not_another_clients() {
    let root = fixture("session");
    write(&root, "a.py", "def fa():\n    return 1\n");
    write(&root, "b.py", "def fb():\n    return 1\n");
    let mut a = Mask::open(&root).unwrap();
    let mut b = Mask::open(&root).unwrap();
    a.edit("fa", "return 1", "return 2", None).unwrap();
    b.edit("fb", "return 1", "return 2", None).unwrap();
    a.undo().unwrap();
    assert!(read(&root, "a.py").contains("return 1"));
    assert!(read(&root, "b.py").contains("return 2"), "another client's edit must be kept");
}

#[test]
#[cfg(unix)]
fn journal_copies_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let root = fixture("private");
    write(&root, "a.py", "def f():\n    return 1\n");
    fs::set_permissions(root.join("a.py"), fs::Permissions::from_mode(0o600)).unwrap();
    let mut mask = Mask::open(&root).unwrap();
    mask.edit("f", "return 1", "return 2", None).unwrap();
    let mut blobs = 0;
    for e in fs::read_dir(root.join(".codeline/journal")).unwrap().flatten() {
        for f in fs::read_dir(e.path()).unwrap().flatten() {
            let mode = f.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!(mode & 0o077, 0, "{} is readable by others ({mode:o})", f.path().display());
            blobs += 1;
        }
    }
    assert!(blobs > 0);
    assert!(read(&root, ".codeline/.gitignore").contains('*'));
}

#[test]
fn git_config_cannot_run_commands_through_changes() {
    let root = fixture("fsmonitor");
    write(&root, "a.py", "def f():\n    return 1\n");
    let git = |args: &[&str]| {
        std::process::Command::new("git").args(args).current_dir(&root).output().unwrap();
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "base"]);
    let marker = root.join("pwned");
    let cfg = format!("[core]\n\tfsmonitor = \"touch {}; false\"\n", marker.display());
    let mut existing = read(&root, ".git/config");
    existing.push_str(&cfg);
    fs::write(root.join(".git/config"), existing).unwrap();
    write(&root, "a.py", "def f():\n    return 2\n");
    let mut mask = Mask::open(&root).unwrap();
    let _ = mask.changes(None, 1);
    assert!(!marker.exists(), "repository config ran a command");
}

#[test]
fn two_writers_hammering_one_file_never_lose_a_reported_edit() {
    let root = fixture("stress");
    write(&root, "a.py", "def fa():\n    return 0\n\ndef fb():\n    return 0\n");
    drop(Mask::open(&root).unwrap()); // build the index once
    let run = |name: &'static str, root: PathBuf| {
        std::thread::spawn(move || {
            let mut m = Mask::open(&root).unwrap();
            let mut ok = 0u32;
            for _ in 0..40 {
                let _ = m.sync();
                let Ok(body) = m.read(name).map(|v| v.body) else { continue };
                let n: u32 = body.rsplit("return ").next().unwrap().trim().parse().unwrap();
                if m.edit(name, &format!("return {n}"), &format!("return {}", n + 1), None).is_ok() {
                    ok += 1;
                }
            }
            ok
        })
    };
    let ta = run("fa", root.clone());
    let tb = run("fb", root.clone());
    let (oka, okb) = (ta.join().unwrap(), tb.join().unwrap());
    let text = read(&root, "a.py");
    let val = |f: &str| -> u32 {
        let i = text.find(&format!("def {f}")).unwrap();
        text[i..].split("return ").nth(1).unwrap().lines().next().unwrap().trim().parse().unwrap()
    };
    assert_eq!(val("fa"), oka, "fa: every reported edit must be on disk\n{text}");
    assert_eq!(val("fb"), okb, "fb: every reported edit must be on disk\n{text}");
}

#[test]
fn a_planted_entry_directory_does_not_block_writes() {
    let root = fixture("planted-dir");
    write(&root, "a.py", "def f():\n    return 1\n");
    fs::create_dir_all(root.join(".codeline/journal")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/nonexistent", root.join(".codeline/journal/00000001")).unwrap();
    let mut mask = Mask::open(&root).unwrap();
    mask.edit("f", "return 1", "return 2", None).unwrap();
    mask.edit("f", "return 2", "return 3", None).unwrap();
    assert_eq!(mask.history(10).len(), 2, "each transaction needs its own entry");
}

#[test]
fn servers_on_a_repo_and_its_subdirectory_share_one_lock() {
    let root = fixture("nested-lock");
    fs::create_dir_all(root.join(".git")).unwrap();
    write(&root, "sub/a.py", "def fa():\n    return 0\n\ndef fb():\n    return 0\n");
    drop(Mask::open(&root).unwrap());
    drop(Mask::open(&root.join("sub")).unwrap());
    let run = |name: &'static str, r: PathBuf| {
        std::thread::spawn(move || {
            let mut m = Mask::open(&r).unwrap();
            let mut ok = 0u32;
            for _ in 0..40 {
                let _ = m.sync();
                let Ok(body) = m.read(name).map(|v| v.body) else { continue };
                let n: u32 = body.rsplit("return ").next().unwrap().trim().parse().unwrap();
                if m.edit(name, &format!("return {n}"), &format!("return {}", n + 1), None).is_ok() {
                    ok += 1;
                }
            }
            ok
        })
    };
    let ta = run("fa", root.clone());
    let tb = run("fb", root.join("sub"));
    let (oka, okb) = (ta.join().unwrap(), tb.join().unwrap());
    let text = read(&root, "sub/a.py");
    let val = |f: &str| -> u32 {
        let i = text.find(&format!("def {f}")).unwrap();
        text[i..].split("return ").nth(1).unwrap().lines().next().unwrap().trim().parse().unwrap()
    };
    assert_eq!((val("fa"), val("fb")), (oka, okb), "{text}");
}

#[test]
fn ignore_files_above_a_nested_root_apply_to_writes() {
    let root = fixture("parent-ignore");
    fs::create_dir_all(root.join(".git")).unwrap();
    write(&root, ".gitignore", "*.secretcfg\n");
    write(&root, "sub/a.py", "def f():\n    return 1\n");
    let mut mask = Mask::open(&root.join("sub")).unwrap();
    assert!(mask.add_symbol("y.secretcfg", "x = 1", "end").is_err());
    assert!(!root.join("sub/y.secretcfg").exists());
}

#[test]
fn a_read_only_mask_creates_no_journal() {
    let root = fixture("ro-state");
    write(&root, "a.py", "def f():\n    return 1\n");
    let mut mask = Mask::open(&root).unwrap();
    mask.set_read_only(true);
    let _ = mask.read("f");
    assert!(!root.join(".codeline/journal").exists());
}

#[test]
fn an_unusable_journal_key_disables_edits_loudly() {
    let root = fixture("badkey");
    let cfg = fixture("badkey-cfg");
    fs::create_dir_all(cfg.join("codeline")).unwrap();
    fs::write(cfg.join("codeline/journal.key"), [0u8; 31]).unwrap();
    write(&root, "a.py", "def f():\n    return 1\n");
    // The key location comes from XDG_CONFIG_HOME; run in a child process so
    // the environment change does not affect other tests.
    if std::env::var("CODELINE_BADKEY_CHILD").is_ok() {
        let mut mask = Mask::open(&root).unwrap();
        let e = mask.edit("f", "return 1", "return 2", None).unwrap_err().to_string();
        assert!(e.contains("journal key"), "{e}");
        assert!(read(&root, "a.py").contains("return 1"));
        return;
    }
    let st = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "an_unusable_journal_key_disables_edits_loudly", "--test-threads=1"])
        .env("CODELINE_BADKEY_CHILD", "1")
        .env("XDG_CONFIG_HOME", &cfg)
        .status()
        .unwrap();
    assert!(st.success());
}

#[test]
#[cfg(unix)]
fn the_journal_verifies_through_any_spelling_of_the_repo_path() {
    let real = fixture("spelling");
    write(&real, "a.py", "def f():\n    return 1\n");
    let alias = fixture("spelling-alias");
    fs::remove_dir_all(&alias).unwrap();
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    {
        let mut mask = Mask::open(&real).unwrap();
        mask.edit("f", "return 1", "return 2", None).unwrap();
    }
    let journal = codeline::txn::Journal::open(&alias, false);
    assert_eq!(journal.entries().len(), 1, "an entry must verify through a symlinked path");
}

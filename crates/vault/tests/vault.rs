//! Every test runs on an invented vault in a temporary folder.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use todo_hub_vault::{Edit, Outcome, Scanner, Scope, Target, Task, has_note_line, tasks_in, write};

struct Vault {
    folder: tempfile::TempDir,
    data: tempfile::TempDir,
}

impl Vault {
    fn new(notes: &[(&str, &str)]) -> Self {
        let vault = Self {
            folder: tempfile::tempdir().unwrap(),
            data: tempfile::tempdir().unwrap(),
        };
        for (path, content) in notes {
            vault.set(path, content.as_bytes());
        }
        vault
    }

    fn root(&self) -> &Path {
        self.folder.path()
    }

    fn set(&self, path: &str, content: &[u8]) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn get(&self, path: &str) -> Vec<u8> {
        fs::read(self.root().join(path)).unwrap()
    }

    /// Every file below the vault, so that a leftover or a second changed file shows.
    fn everything(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(folder: &Path, into: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    walk(&entry.path(), into);
                } else {
                    into.insert(entry.path(), fs::read(entry.path()).unwrap());
                }
            }
        }
        let mut all = BTreeMap::new();
        walk(self.root(), &mut all);
        all
    }

    fn scan(&self) -> Vec<Task> {
        Scanner::default()
            .scan(self.root(), &Scope::default())
            .unwrap()
            .tasks
    }

    fn write(&self, target: &Target, edit: &Edit) -> Outcome {
        self.write_with(target, edit, |_, _| true)
    }

    fn write_with(
        &self,
        target: &Target,
        edit: &Edit,
        journal: impl FnMut(u64, u64) -> bool,
    ) -> Outcome {
        let backups = self.data.path().join("backups");
        let scope = Scope::default();
        write(
            self.root(),
            &scope,
            target,
            edit,
            &backups,
            Duration::ZERO,
            journal,
        )
    }
}

fn target(tasks: &[Task], text: &str, position: u32) -> Target {
    tasks
        .iter()
        .find(|t| t.text == text && t.position == position)
        .unwrap_or_else(|| panic!("no task {text:?} at {position}: {tasks:?}"))
        .target()
}

fn open_texts(tasks: &[Task]) -> Vec<&str> {
    tasks
        .iter()
        .filter(|t| t.open)
        .map(|t| t.text.as_str())
        .collect()
}

const AWKWARD: &str = "---
tags: [a]
todo: |
  - [ ] in frontmatter
---
# Kitchen
- [ ] fix the tap
\t- [ ] buy a washer
- [x] already done
* [ ] star bullet
1. [ ] numbered
> - [ ] quoted

```
- [ ] in a fence
```

~~~~md
~~~
- [ ] still in the fence
~~~~

    - [ ] indented code

<!--
- [ ] in a comment
-->

[ ] no bullet
- [] no space

## Next steps ##
- [ ] fix the tap
";

#[test]
fn lists_every_open_box_and_nothing_else() {
    let tasks = tasks_in("Home/Kitchen.md", AWKWARD);
    assert_eq!(
        open_texts(&tasks),
        [
            "fix the tap",
            "buy a washer",
            "star bullet",
            "numbered",
            "quoted",
            "fix the tap"
        ]
    );
    assert_eq!(tasks[0].heading, "Kitchen");
    assert_eq!(tasks.last().unwrap().heading, "Next steps");
    assert!(tasks.iter().all(|t| t.note == "Home/Kitchen.md"));
}

#[test]
fn equal_lines_are_told_apart_by_position_ticked_ones_included() {
    let tasks = tasks_in(
        "a.md",
        "- [x] call\n- [ ] call\n- [ ] call\n# B\n- [ ] call\n",
    );
    let seen: Vec<_> = tasks
        .iter()
        .map(|t| (t.heading.as_str(), t.position, t.count, t.open))
        .collect();
    assert_eq!(
        seen,
        [
            ("", 0, 3, false),
            ("", 1, 3, true),
            ("", 2, 3, true),
            ("B", 0, 1, true)
        ]
    );
}

#[test]
fn leaves_out_excluded_and_hidden_folders_and_keeps_to_the_sections() {
    let box_ = "- [ ] x\n";
    let vault = Vault::new(&[
        ("In/a.md", box_),
        ("In/Deep/b.md", box_),
        ("In/Private/c.md", box_),
        ("Out/d.md", box_),
        ("_Templates/e.md", box_),
        ("In/.trash/f.md", box_),
        (".obsidian/g.md", box_),
        ("h.txt", box_),
    ]);
    let notes = |scope: &Scope| {
        let scan = Scanner::default().scan(vault.root(), scope).unwrap();
        let mut notes: Vec<String> = scan.tasks.into_iter().map(|t| t.note).collect();
        notes.sort();
        notes
    };
    assert_eq!(
        notes(&Scope::default()),
        ["In/Deep/b.md", "In/Private/c.md", "In/a.md", "Out/d.md"]
    );
    let mut scope = Scope::new("in\n", "");
    scope.exclude.push("private".into());
    assert_eq!(notes(&scope), ["In/Deep/b.md", "In/a.md"]);
}

/// A tick changes its box and nothing else, a note adds its line and nothing else.
#[test]
fn a_tick_and_a_note_change_only_what_they_say() {
    for eol in ["\n", "\r\n"] {
        for (bom, end) in [("", "\n"), ("\u{feff}", "")] {
            let text = |lines: &[&str]| {
                format!(
                    "{bom}{}{}",
                    lines.join(eol),
                    if end.is_empty() { "" } else { eol }
                )
            };
            let before = [
                "# Shop",
                "- [ ] milk  ",
                "  - [ ] oat milk",
                "- [ ] bread ",
                "  from the corner",
                "  - white",
                "- [ ] last",
            ];
            let vault = Vault::new(&[("n.md", &text(&before)), ("other.md", "- [ ] milk\n")]);
            let was = vault.everything();
            let tasks = vault.scan();
            let milk = tasks
                .iter()
                .find(|t| t.note == "n.md" && t.text == "milk")
                .unwrap()
                .target();
            assert_eq!(vault.write(&milk, &Edit::Tick), Outcome::Done);
            let mut after = before;
            after[1] = "- [x] milk  ";
            assert_eq!(vault.get("n.md"), text(&after).into_bytes());

            let bread = target(&vault.scan(), "bread", 0);
            let note = Edit::note("2027-01-05", "called the shop");
            assert_eq!(vault.write(&bread, &note), Outcome::Done);
            let last = target(&vault.scan(), "last", 0);
            assert_eq!(vault.write(&last, &note), Outcome::Done);
            let expected = [
                "# Shop",
                "- [x] milk  ",
                "  - [ ] oat milk",
                "- [ ] bread ",
                "  from the corner",
                "  - Note 2027-01-05: called the shop",
                "  - white",
                "- [ ] last",
                "  - Note 2027-01-05: called the shop",
            ];
            assert_eq!(
                vault.get("n.md"),
                text(&expected).into_bytes(),
                "{eol:?} {end:?}"
            );

            let is_note = vault.root().join("n.md");
            for (path, content) in vault.everything() {
                if path != is_note {
                    assert_eq!(Some(&content), was.get(&path), "{path:?}");
                }
            }
            assert_eq!(
                vault.everything().len(),
                was.len(),
                "no file is left behind"
            );
        }
    }
}

#[test]
fn a_note_is_indented_like_the_list_it_is_in() {
    for (before, after) in [
        ("10. [ ] a\n", "10. [ ] a\n    - N\n"),
        ("- [ ] p\n\t- [ ] a\n", "- [ ] p\n\t- [ ] a\n\t\t- N\n"),
        ("> - [ ] a\n> more\n", "> - [ ] a\n> more\n>   - N\n"),
        ("- [ ] a\nlazy\n\ntext\n", "- [ ] a\nlazy\n  - N\n\ntext\n"),
    ] {
        let vault = Vault::new(&[("n.md", before)]);
        let a = target(&vault.scan(), "a", 0);
        let outcome = vault.write(&a, &Edit::Note("N".into()));
        assert_eq!(outcome, Outcome::Done, "{before:?}");
        assert_eq!(String::from_utf8(vault.get("n.md")).unwrap(), after);
    }
}

#[test]
fn typed_text_cannot_add_lines_boxes_or_comments() {
    let typed = "a\n- [ ] b\r\n# c\u{2028}- [ ] d\u{85}e %% f <!-- g <div>";
    let Edit::Note(line) = Edit::note("2027-01-05", typed) else {
        unreachable!()
    };
    assert!(!line.contains(['\n', '\r', '\u{2028}', '\u{85}']));
    assert!(!line.contains("%%") && !line.contains(" <!") && !line.contains(" <d"));
    let vault = Vault::new(&[("n.md", "- [ ] t\n\n- [ ] u\n")]);
    let t = target(&vault.scan(), "t", 0);
    assert_eq!(
        vault.write(&t, &Edit::note("2027-01-05", typed)),
        Outcome::Done
    );
    assert_eq!(open_texts(&vault.scan()), ["t", "u"]);
    assert_eq!(
        String::from_utf8(vault.get("n.md"))
            .unwrap()
            .lines()
            .count(),
        4
    );
    // Even a line that skipped the cleaning cannot add a box.
    let u = target(&vault.scan(), "u", 0);
    let was = vault.everything();
    assert_ne!(
        vault.write(&u, &Edit::Note("x\n- [ ] y".into())),
        Outcome::Done
    );
    assert_eq!(vault.everything(), was);
}

#[test]
fn writes_nothing_when_the_line_is_gone_or_no_longer_unique() {
    let vault = Vault::new(&[("n.md", "- [ ] one\n- [ ] two\n")]);
    let one = target(&vault.scan(), "one", 0);
    for changed in ["- [ ] two\n", "- [ ] one\n- [ ] one\n", "# H\n- [ ] one\n"] {
        vault.set("n.md", changed.as_bytes());
        assert_eq!(
            vault.write(&one, &Edit::Tick),
            Outcome::Changed,
            "{changed}"
        );
        assert_eq!(vault.get("n.md"), changed.as_bytes());
    }
    fs::remove_file(vault.root().join("n.md")).unwrap();
    assert_eq!(vault.write(&one, &Edit::Tick), Outcome::Changed);
    assert!(vault.everything().is_empty());
}

#[test]
fn a_line_ticked_in_the_note_needs_no_write() {
    let vault = Vault::new(&[("n.md", "- [ ] one\n")]);
    let one = target(&vault.scan(), "one", 0);
    vault.set("n.md", b"- [X] one\n");
    assert_eq!(vault.write(&one, &Edit::Tick), Outcome::Done);
    assert_eq!(vault.get("n.md"), b"- [X] one\n");
    assert_eq!(vault.write(&one, &Edit::Note("N".into())), Outcome::Done);
}

#[test]
fn a_note_edited_or_deleted_during_a_write_is_left_alone() {
    let vault = Vault::new(&[("n.md", "- [ ] one\n")]);
    let one = target(&vault.scan(), "one", 0);
    let path = vault.root().join("n.md");
    let outcome = vault.write_with(&one, &Edit::Tick, |_, _| {
        fs::write(&path, "- [ ] one\nnew words\n").unwrap();
        true
    });
    assert_eq!(outcome, Outcome::Busy);
    assert_eq!(vault.get("n.md"), b"- [ ] one\nnew words\n");
    assert_eq!(vault.everything().len(), 1);

    let outcome = vault.write_with(&one, &Edit::Tick, |_, _| {
        fs::remove_file(&path).unwrap();
        true
    });
    assert_eq!(outcome, Outcome::Busy);
    assert!(vault.everything().is_empty());
}

#[test]
fn keeps_the_old_version_and_tells_the_journal_before_it_writes() {
    let vault = Vault::new(&[("n.md", "- [ ] one\n")]);
    let one = target(&vault.scan(), "one", 0);
    let mut seen = None;
    let outcome = vault.write_with(&one, &Edit::Tick, |before, after| {
        seen = Some((before, after));
        assert_eq!(vault.get("n.md"), b"- [ ] one\n");
        false
    });
    assert_eq!(outcome, Outcome::Busy);
    assert_eq!(vault.get("n.md"), b"- [ ] one\n");
    assert_eq!(vault.write(&one, &Edit::Tick), Outcome::Done);
    let (before, after) = seen.unwrap();
    assert_eq!(todo_hub_vault::fingerprint(b"- [ ] one\n"), before);
    assert_eq!(todo_hub_vault::fingerprint(&vault.get("n.md")), after);
    let kept: Vec<_> = fs::read_dir(vault.data.path().join("backups"))
        .unwrap()
        .map(|entry| fs::read(entry.unwrap().path()).unwrap())
        .collect();
    assert!(kept.iter().all(|old| old == b"- [ ] one\n"));
    assert!(!kept.is_empty());
}

#[test]
fn old_copies_go_after_thirty_days() {
    let folder = tempfile::tempdir().unwrap();
    let old = folder.path().join("old.md");
    let new = folder.path().join("new.md");
    fs::write(&old, "x").unwrap();
    fs::write(&new, "x").unwrap();
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(31 * 24 * 3600);
    let file = fs::File::options().write(true).open(&old).unwrap();
    file.set_modified(long_ago).unwrap();
    drop(file);
    todo_hub_vault::prune_backups(folder.path());
    assert!(!old.exists() && new.exists());
}

#[test]
fn a_harmful_path_writes_nothing() {
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("o.md"), "- [ ] one\n").unwrap();
    let vault = Vault::new(&[("n.md", "- [ ] one\n"), ("_Templates/t.md", "- [ ] one\n")]);
    let good = target(&vault.scan(), "one", 0);
    let was = vault.everything();
    let absolute = outside
        .path()
        .join("o.md")
        .to_string_lossy()
        .replace('\\', "/");
    let name = outside.path().file_name().unwrap().to_string_lossy();
    let around = format!("../{name}/o.md");
    for path in [
        absolute.as_str(),
        around.as_str(),
        "..\\n.md",
        "a/../n.md",
        "./n.md",
        "/n.md",
        "n.md:stream.md",
        "_Templates/t.md",
        "n.txt",
        "",
    ] {
        let bad = Target {
            note: path.to_owned(),
            ..good.clone()
        };
        assert_eq!(vault.write(&bad, &Edit::Tick), Outcome::Changed, "{path}");
    }
    assert_eq!(vault.everything(), was);
    assert_eq!(
        fs::read(outside.path().join("o.md")).unwrap(),
        b"- [ ] one\n"
    );
}

/// A junction needs no rights on Windows; elsewhere a symbolic link does the same.
fn link(from: &Path, to: &Path) {
    #[cfg(windows)]
    {
        let done = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(from)
            .arg(to)
            .output()
            .unwrap();
        assert!(done.status.success());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, from).unwrap();
}

#[test]
fn a_link_out_of_the_vault_is_neither_read_nor_written() {
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("o.md"), "- [ ] one\n").unwrap();
    let vault = Vault::new(&[]);
    link(&vault.root().join("out"), outside.path());
    assert!(vault.scan().is_empty());
    let through = Target {
        note: "out/o.md".into(),
        heading: String::new(),
        text: "one".into(),
        position: 0,
        count: 1,
        near: None,
    };
    assert_eq!(vault.write(&through, &Edit::Tick), Outcome::Changed);
    assert_eq!(
        fs::read(outside.path().join("o.md")).unwrap(),
        b"- [ ] one\n"
    );
}

#[test]
fn large_and_other_encodings_are_reported_and_left_alone() {
    let vault = Vault::new(&[("ok.md", "- [ ] one\n")]);
    vault.set("latin.md", b"- [ ] caf\xe9\n");
    vault.set("large.md", &"- [ ] one\n".repeat(300_000).into_bytes());
    let scan = Scanner::default()
        .scan(vault.root(), &Scope::default())
        .unwrap();
    assert_eq!(scan.tasks.len(), 1);
    let mut unread: Vec<&str> = scan.unread.iter().map(|u| u.path.as_str()).collect();
    unread.sort();
    assert_eq!(unread, ["large.md", "latin.md"]);
    let latin = Target {
        note: "latin.md".into(),
        heading: String::new(),
        text: "caf".into(),
        position: 0,
        count: 1,
        near: None,
    };
    let was = vault.everything();
    assert!(matches!(
        vault.write(&latin, &Edit::Tick),
        Outcome::Refused(_)
    ));
    assert_eq!(vault.everything(), was);
}

#[cfg(windows)]
#[test]
fn a_note_another_program_holds_open_waits() {
    use std::os::windows::fs::OpenOptionsExt;
    let vault = Vault::new(&[("n.md", "- [ ] one\n")]);
    let one = target(&vault.scan(), "one", 0);
    let held = fs::File::options()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(vault.root().join("n.md"))
        .unwrap();
    assert_eq!(vault.write(&one, &Edit::Tick), Outcome::Busy);
    let scan = Scanner::default()
        .scan(vault.root(), &Scope::default())
        .unwrap();
    assert_eq!(scan.unread.len(), 1);
    drop(held);
    assert_eq!(vault.write(&one, &Edit::Tick), Outcome::Done);
}

#[test]
fn a_missing_vault_is_an_error_and_not_an_empty_vault() {
    let folder = tempfile::tempdir().unwrap();
    let gone = folder.path().join("gone");
    assert!(Scanner::default().scan(&gone, &Scope::default()).is_err());
}

#[test]
fn a_thousand_tasks_are_quick() {
    let note = |n: usize| {
        format!(
            "# H\n{}",
            (0..30)
                .map(|i| format!("- [ ] task {n}-{i}\n"))
                .collect::<String>()
        )
    };
    let vault = Vault::new(&[]);
    for n in 0..50 {
        vault.set(&format!("S/{n}.md"), note(n).as_bytes());
    }
    let mut scanner = Scanner::default();
    let started = std::time::Instant::now();
    for _ in 0..3 {
        let scan = scanner.scan(vault.root(), &Scope::default()).unwrap();
        assert_eq!(scan.tasks.len(), 1500);
    }
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_note_never_takes_over_the_lines_below_it() {
    for (before, after) in [
        ("- [ ] a\n    - child\n", "- [ ] a\n    - N\n    - child\n"),
        (
            "- [ ] a\n\n    - child\n",
            "- [ ] a\n    - N\n\n    - child\n",
        ),
        (
            "- [ ] a\n\n    more words\n",
            "- [ ] a\n    - N\n\n    more words\n",
        ),
        ("- [ ] a\n  #tag\n", "- [ ] a\n  #tag\n  - N\n"),
        ("- [ ] a\n  ***bold***\n", "- [ ] a\n  ***bold***\n  - N\n"),
        (
            "- [ ] a\n  <https://example.test>\n",
            "- [ ] a\n  <https://example.test>\n  - N\n",
        ),
        (
            "- [ ] a\n  2027. was good\n",
            "- [ ] a\n  2027. was good\n  - N\n",
        ),
    ] {
        let vault = Vault::new(&[("n.md", before)]);
        let a = target(&vault.scan(), "a", 0);
        assert_eq!(
            vault.write(&a, &Edit::Note("N".into())),
            Outcome::Done,
            "{before:?}"
        );
        assert_eq!(
            String::from_utf8(vault.get("n.md")).unwrap(),
            after,
            "{before:?}"
        );
    }
}

#[test]
fn a_typed_backslash_cannot_open_a_comment() {
    let Edit::Note(line) = Edit::note("2027-01-05", r"\<!-- x \\<b>") else {
        unreachable!()
    };
    assert!(line.ends_with(r"\<!-- x \<b>"), "{line}");
}

#[test]
fn a_write_that_does_not_happen_leaves_no_copy() {
    let vault = Vault::new(&[("n.md", "- [ ] one\n")]);
    let one = target(&vault.scan(), "one", 0);
    for _ in 0..3 {
        assert_eq!(
            vault.write_with(&one, &Edit::Tick, |_, _| false),
            Outcome::Busy
        );
    }
    assert_eq!(
        fs::read_dir(vault.data.path().join("backups"))
            .unwrap()
            .count(),
        0
    );
}

/// Equal lines look the same; what stands around them tells them apart.
#[test]
fn an_equal_line_that_moved_into_its_place_is_not_written() {
    let vault = Vault::new(&[("n.md", "- [ ] call\n- [ ] x\n- [ ] call\n")]);
    let second = target(&vault.scan(), "call", 1);
    vault.set("n.md", b"- [ ] x\n- [ ] call\n- [ ] call\n");
    assert_eq!(vault.write(&second, &Edit::Tick), Outcome::Changed);
    assert_eq!(vault.get("n.md"), b"- [ ] x\n- [ ] call\n- [ ] call\n");
}

#[test]
fn a_half_saved_note_is_judged_only_once_it_is_left_alone() {
    let vault = Vault::new(&[("n.md", "- [ ] one\n")]);
    let one = target(&vault.scan(), "one", 0);
    vault.set("n.md", b"- [ ] on");
    let backups = vault.data.path().join("backups");
    let hour = Duration::from_secs(3600);
    let go = |quiet| {
        write(
            vault.root(),
            &Scope::default(),
            &one,
            &Edit::Tick,
            &backups,
            quiet,
            |_, _| true,
        )
    };
    assert_eq!(go(hour), Outcome::Busy);
    assert_eq!(go(Duration::ZERO), Outcome::Changed);
}

/// Whatever the note looks like, a write is refused or changes exactly what it says.
#[test]
fn any_mix_of_awkward_lines_is_refused_or_changed_exactly() {
    const PARTS: [&str; 16] = [
        "- [ ] a",
        "  - [ ] a",
        "\t- [ ] b",
        "> - [ ] q",
        "10. [ ] n",
        "",
        "  more",
        "lazy",
        "    deep",
        "```",
        "# H",
        "- plain",
        "    - child",
        "<!--",
        "---",
        "> quoted",
    ];
    let note = "N";
    let mut done = 0;
    for seed in 0..1500u32 {
        let mut state = seed.wrapping_mul(2_654_435_761).wrapping_add(7);
        let mut next = |n: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state % n) as usize
        };
        let eol = ["\n", "\r\n"][next(2)];
        let lines: Vec<&str> = (0..next(6) + 1).map(|_| PARTS[next(16)]).collect();
        let bom = ["", "\u{feff}"][next(2)];
        let end = ["", eol][next(2)];
        let old = format!("{bom}{}{end}", lines.join(eol));
        let vault = Vault::new(&[("n.md", &old)]);
        for task in vault.scan().into_iter().filter(|t| t.open).take(2) {
            for edit in [Edit::Tick, Edit::Note(note.into())] {
                vault.set("n.md", old.as_bytes());
                let outcome = vault.write(&task.target(), &edit);
                let new = String::from_utf8(vault.get("n.md")).unwrap();
                if outcome != Outcome::Done {
                    assert_eq!(new, old, "{old:?}");
                    continue;
                }
                done += 1;
                let same = old
                    .bytes()
                    .zip(new.bytes())
                    .take_while(|(a, b)| a == b)
                    .count();
                match edit {
                    Edit::Tick => {
                        assert_eq!(new.len(), old.len(), "{old:?}");
                        assert_eq!(new[same + 1..], old[same + 1..], "{old:?}");
                        assert_eq!(&new[same..same + 1], "x", "{old:?}");
                    }
                    Edit::Note(_) => {
                        let added = new.len() - old.len();
                        let point = (0..=old.len()).any(|p| {
                            old.is_char_boundary(p)
                                && new.starts_with(&old[..p])
                                && new.ends_with(&old[p..])
                                && new.get(p..p + added).is_some_and(|s| {
                                    s.matches("- N").count() == 1 && s.matches('\n').count() == 1
                                })
                        });
                        assert!(point, "{old:?} {new:?}");
                    }
                }
            }
        }
    }
    assert!(done > 500, "{done}");
}

/// The note must land under its own task whatever the next item looks like.
#[test]
fn a_note_goes_before_the_next_item_of_any_number_or_none() {
    for (old, new) in [
        ("1. [ ] a\n2. [ ] b\n", "1. [ ] a\n   - N\n2. [ ] b\n"),
        ("9) [ ] a\n10) x\n", "9) [ ] a\n   - N\n10) x\n"),
        ("- [ ] a\n- \n", "- [ ] a\n  - N\n- \n"),
        ("- [ ] a\n-\tb\n", "- [ ] a\n  - N\n-\tb\n"),
        (
            "- [ ] a\n  <mark>b</mark>\n",
            "- [ ] a\n  <mark>b</mark>\n  - N\n",
        ),
    ] {
        let vault = Vault::new(&[("n.md", old)]);
        let a = target(&vault.scan(), "a", 0);
        assert_eq!(
            vault.write(&a, &Edit::Note("N".into())),
            Outcome::Done,
            "{old:?}"
        );
        assert_eq!(String::from_utf8(vault.get("n.md")).unwrap(), new);
    }
}

#[test]
fn a_note_line_counts_as_written_only_under_its_own_task() {
    let vault = Vault::new(&[("n.md", "- [ ] a\n  - N\n- [ ] b\n")]);
    let tasks = vault.scan();
    let has = |text| {
        has_note_line(
            vault.root(),
            &Scope::default(),
            &target(&tasks, text, 0),
            "N",
        )
    };
    assert!(has("a"));
    assert!(!has("b"));
}

/// A tab reaches the next fourth column, after a list marker and in an indent.
#[test]
fn tabs_count_to_the_next_fourth_column() {
    for (old, new) in [
        ("-\t[ ] a\n", "-\t[ ] a\n    - N\n"),
        ("- [ ] a\n\t2. x\n", "- [ ] a\n\t2. x\n  - N\n"),
    ] {
        let vault = Vault::new(&[("n.md", old)]);
        let a = vault.scan().remove(0).target();
        let outcome = vault.write(&a, &Edit::Note("N".into()));
        assert_eq!(outcome, Outcome::Done, "{old:?}");
        assert_eq!(String::from_utf8(vault.get("n.md")).unwrap(), new);
    }
}

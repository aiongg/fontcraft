use std::path::PathBuf;
use std::time::Instant;

use super::*;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("craft-marks-{name}-{}", MarkId::random()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn invalid_section_leaves_the_file_untouched() {
    let dir = temp_dir("guard");
    let file = dir.join("config.toml");
    let text = "schema_version = 1\n# my notes\nfavourites = [\"not a face id\"]\n\n[[tags]]\nid = \"00000000-0000-4000-8000-000000000001\"\nname = \"kept\"\n";
    std::fs::write(&file, text).unwrap();

    let mut store = MarksStore::open(&dir);
    let why = store.read_only().expect("read-only").clone();
    assert!(!why.section_errors.is_empty());

    assert!(matches!(store.toggle_favourite(FaceId(1)), Err(MarksError::ReadOnly)));
    assert!(matches!(store.create_tag("new", 0), Err(MarksError::ReadOnly)));
    assert!(store.flush().is_err());
    store.tick(Instant::now());
    assert_eq!(store.revision(), 0);

    assert_eq!(std::fs::read(&file).unwrap(), text.as_bytes());
    let names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names.len(), 1, "no backup or other file written: {names:?}");

    // Starting over keeps the old file aside and gives a writable store.
    store.start_over().unwrap();
    assert!(store.read_only().is_none());
    store.create_tag("fresh", 0).unwrap();
    store.flush().unwrap();
    let aside = std::fs::read_dir(&dir).unwrap().any(|e| std::fs::read(e.unwrap().path()).is_ok_and(|b| b == text.as_bytes()));
    assert!(aside);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn replaced_face_keeps_its_marks() {
    let mut store = MarksStore::in_memory();
    let (old, new, other) = (FaceId(1), FaceId(2), FaceId(3));
    let collection = store.create_collection("Headings", 4).unwrap();
    let tag = store.create_tag("Serif", 0).unwrap();
    store.add_to_collection(collection, &[other, old]).unwrap();
    store.add_to_tag(tag, &[old]).unwrap();
    store.toggle_favourite(old).unwrap();
    assert_eq!(store.index().marks_of(old).count_ones(), 3);

    let before = store.revision();
    assert_eq!(store.apply_replaced(old, new).unwrap(), 3);
    assert!(store.revision() > before);

    let index = store.index();
    assert_eq!(index.marks_of(old), 0);
    assert_eq!(index.marks_of(new).count_ones(), 3);
    assert!(index.is_favourite(new));
    assert!(index.members(collection).unwrap().contains(&new));
    // The face keeps its place in the collection.
    assert_eq!(store.data().collections[0].members, vec![other, new]);
}

#[test]
fn a_damaged_file_stays_guarded_in_the_next_session() {
    let dir = temp_dir("again");
    let file = dir.join("config.toml");
    let backup = recovery::backup_path(&file);
    let mut store = MarksStore::open(&dir);
    store.create_tag("first", 0).unwrap();
    store.flush().unwrap();
    store.create_tag("second", 0).unwrap();
    store.flush().unwrap();
    drop(store);
    let good = std::fs::read(&backup).expect("the second save keeps a backup");
    std::fs::write(&file, "not [valid toml").unwrap();

    // The first session moves the file aside; the second finds no config.toml beside the backup.
    for _ in 0..2 {
        let mut store = MarksStore::open(&dir);
        assert!(store.read_only().is_some());
        assert!(matches!(store.create_tag("lost", 0), Err(MarksError::ReadOnly)));
        assert!(store.flush().is_err());
    }
    assert_eq!(std::fs::read(&backup).unwrap(), good, "the backup survives");

    let mut store = MarksStore::open(&dir);
    store.restore_backup().unwrap();
    assert!(store.read_only().is_none());
    assert!(store.data().tags.iter().any(|t| t.name == "first"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn faces_two_instances_add_to_one_collection_both_stay() {
    let dir = temp_dir("members");
    let mut first = MarksStore::open(&dir);
    let collection = first.create_collection("Shared", 0).unwrap();
    first.flush().unwrap();
    let mut second = MarksStore::open(&dir);

    first.add_to_collection(collection, &[FaceId(1)]).unwrap();
    second.add_to_collection(collection, &[FaceId(2)]).unwrap();
    first.flush().unwrap();
    second.flush().unwrap();

    let reopened = MarksStore::open(&dir);
    let members = &reopened.data().collections[0].members;
    assert!(members.contains(&FaceId(1)) && members.contains(&FaceId(2)), "{members:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_mark_holds_faces_when_the_file_has_some_or_cannot_be_read() {
    let dir = temp_dir("holds");
    let mut first = MarksStore::open(&dir);
    let (collection, tag) = (first.create_collection("Shared", 0).unwrap(), first.create_tag("Shared", 0).unwrap());
    assert!(!first.holds_faces(collection) && !first.holds_faces(tag), "nothing is saved yet");
    first.flush().unwrap();
    assert!(!first.holds_faces(collection) && !first.holds_faces(tag), "both are saved empty");

    let mut second = MarksStore::open(&dir);
    second.add_to_collection(collection, &[FaceId(1)]).unwrap();
    assert!(second.holds_faces(collection), "a face not saved yet counts");
    second.flush().unwrap();
    assert!(first.holds_faces(collection) && !first.holds_faces(tag), "the other instance's face is in the collection alone");

    for damaged in ["not [valid toml", "schema_version = 9999\n", "schema_version = 1\ntags = \"none\"\n"] {
        std::fs::write(dir.join("config.toml"), damaged).unwrap();
        assert!(first.holds_faces(tag), "{damaged:?} may hold some");
        assert_eq!(std::fs::read_to_string(dir.join("config.toml")).unwrap(), damaged, "the file stays as it is");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_mark_may_hold_faces_when_the_damaged_file_was_moved_aside() {
    let dir = temp_dir("holds-aside");
    let mut first = MarksStore::open(&dir);
    let id = first.create_collection("Shared", 0).unwrap();
    first.flush().unwrap();
    std::fs::write(dir.join("config.toml"), "not [valid toml").unwrap();
    let second = MarksStore::open(&dir);
    assert!(second.read_only().is_some_and(|why| why.broken_moved_to.is_some()), "the second instance moves the file aside");
    assert!(first.holds_faces(id));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn tags_stored_without_colours_keep_the_colours_they_showed_when_one_is_deleted() {
    let dir = temp_dir("old-tags");
    let tag = |n: u8| format!("[[tags]]\nid = \"00000000-0000-4000-8000-00000000000{n}\"\nname = \"t{n}\"\n\n");
    std::fs::write(dir.join("config.toml"), format!("schema_version = 1\n\n{}{}{}", tag(1), tag(2), tag(3))).unwrap();
    let mut store = MarksStore::open(&dir);
    assert!(store.read_only().is_none(), "a file from before tag colours loads");

    let colours = |store: &MarksStore| store.data().tags.iter().map(|t| (t.id, t.colour)).collect::<Vec<_>>();
    let before = colours(&store);
    assert!(before[0].1 != before[1].1 && before[1].1 != before[2].1, "neighbouring tags differ: {before:?}");
    store.delete_tag(before[0].0).unwrap();
    assert_eq!(colours(&store), before[1..], "the tags after the deleted one keep their colours");
    std::fs::remove_dir_all(&dir).unwrap();
}

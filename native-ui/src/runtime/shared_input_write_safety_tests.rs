use super::*;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io::ErrorKind;
use std::os::unix::fs::FileExt;

struct ScriptedPwrite {
    outcomes: RefCell<VecDeque<Result<usize, ErrorKind>>>,
    calls: Cell<usize>,
    writes: RefCell<Vec<(u64, Vec<u8>)>>,
}

impl ScriptedPwrite {
    fn new(outcomes: impl IntoIterator<Item = Result<usize, ErrorKind>>) -> Self {
        Self {
            outcomes: RefCell::new(outcomes.into_iter().collect()),
            calls: Cell::new(0),
            writes: RefCell::new(Vec::new()),
        }
    }
}

impl FileExt for ScriptedPwrite {
    fn read_at(&self, _buffer: &mut [u8], _offset: u64) -> std::io::Result<usize> {
        Ok(0)
    }

    fn write_at(&self, buffer: &[u8], offset: u64) -> std::io::Result<usize> {
        self.calls.set(self.calls.get() + 1);
        self.writes.borrow_mut().push((offset, buffer.to_vec()));

        match self
            .outcomes
            .borrow_mut()
            .pop_front()
            .unwrap_or(Ok(buffer.len()))
        {
            Ok(count) => Ok(count),
            Err(kind) => Err(std::io::Error::new(kind, "injected pwrite failure")),
        }
    }
}

#[test]
fn output_open_rejects_symlink_hardlink_and_nonregular_targets() {
    use std::os::unix::fs::symlink;

    let dir = std::env::temp_dir().join(format!("katwalk-input-open-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let target = dir.join("target");
    let input = dir.join("input");
    let original = b"unrelated file contents";
    fs::write(&target, original).unwrap();

    symlink(&target, &input).unwrap();
    assert!(StickOutput::open_output_file(&input).is_err());
    assert_eq!(fs::read(&target).unwrap(), original);
    fs::remove_file(&input).unwrap();

    fs::hard_link(&target, &input).unwrap();
    assert!(StickOutput::open_output_file(&input).is_err());
    assert_eq!(fs::read(&target).unwrap(), original);
    fs::remove_file(&input).unwrap();

    fs::create_dir(&input).unwrap();
    assert!(StickOutput::open_output_file(&input).is_err());
    fs::remove_dir(&input).unwrap();

    let file = StickOutput::open_output_file(&input).unwrap();
    assert_eq!(file.metadata().unwrap().len(), 16);
    drop(file);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn state_publish_does_not_follow_preexisting_temporary_symlink() {
    use std::os::unix::fs::symlink;

    let dir = std::env::temp_dir().join(format!("katwalk-state-link-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let target = dir.join("target");
    let path = dir.join("state.json");
    let temp = path.with_extension("json.tmp");
    let original = b"unrelated file contents";
    fs::write(&target, original).unwrap();
    symlink(&target, &temp).unwrap();

    publish_state(&path, &LiveState::default()).unwrap();

    assert_eq!(fs::read(&target).unwrap(), original);
    assert!(
        fs::symlink_metadata(&temp)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    let state: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(state["connected"], false);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn shared_input_frame_uses_one_complete_positioned_write() {
    let file = ScriptedPwrite::new([Ok(16)]);
    let frame = [0x5a; 16];
    StickOutput::write_frame_once(&file, &frame).unwrap();

    assert_eq!(file.calls.get(), 1);
    assert_eq!(file.writes.borrow().as_slice(), &[(0, frame.to_vec())]);
}

#[test]
fn shared_input_short_write_fails_without_retry_or_frame_splitting() {
    let file = ScriptedPwrite::new([Ok(7), Ok(16)]);
    let frame = [0xa5; 16];
    let error = StickOutput::write_frame_once(&file, &frame).unwrap_err();

    assert_eq!(error.kind(), ErrorKind::WriteZero);
    assert_eq!(file.calls.get(), 1);
    assert_eq!(file.writes.borrow().as_slice(), &[(0, frame.to_vec())]);
}

#[test]
fn shared_input_pwrite_error_propagates_without_retry() {
    let file = ScriptedPwrite::new([Err(ErrorKind::BrokenPipe), Ok(16)]);
    let error = StickOutput::write_frame_once(&file, &[0; 16]).unwrap_err();

    assert_eq!(error.kind(), ErrorKind::BrokenPipe);
    assert_eq!(file.calls.get(), 1);
}

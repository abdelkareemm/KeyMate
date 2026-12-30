//! Replacing files and bundles with a rollback.
//!
//! Every replaced item is first renamed to `<name>.old` (Windows lets a running exe and loaded DLLs be renamed, and
//! macOS lets a running bundle be moved), the new item is moved in, and if anything fails the already-done steps are
//! undone in reverse order. The `.old` files are removed by [`cleanup_old`] once the new version has started.

use crate::Result;
use std::fs;
use std::path::{Path, PathBuf};

fn old_name(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".old");
    PathBuf::from(s)
}

fn remove_any(p: &Path) {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => {
            let _ = fs::remove_dir_all(p);
        }
        Ok(_) => {
            let _ = fs::remove_file(p);
        }
        Err(_) => {}
    }
}

/// Every file below `dir`, as paths relative to it.
pub fn list_files(dir: &Path) -> Result<Vec<PathBuf>> {
    fn walk(base: &Path, cur: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
        for e in fs::read_dir(cur).map_err(|e| format!("cannot read {}: {e}", cur.display()))? {
            let e = e.map_err(|e| e.to_string())?;
            let ft = e.file_type().map_err(|e| e.to_string())?;
            let p = e.path();
            if ft.is_dir() {
                walk(base, &p, out)?;
            } else if ft.is_file() {
                out.push(
                    p.strip_prefix(base)
                        .map_err(|e| e.to_string())?
                        .to_path_buf(),
                );
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort();
    Ok(out)
}

/// What a swap changed, so it can be undone or finished.
#[derive(Debug, Default)]
pub struct Journal {
    /// (target, backup) for files that existed before.
    replaced: Vec<(PathBuf, PathBuf)>,
    /// Targets that did not exist before.
    created: Vec<PathBuf>,
}

impl Journal {
    /// Undo everything, newest first.
    pub fn rollback(&mut self) {
        for t in self.created.drain(..).rev() {
            let _ = fs::remove_file(t);
        }
        for (t, b) in self.replaced.drain(..).rev() {
            remove_any(&t);
            let _ = fs::rename(&b, &t);
        }
    }

    /// Delete the backups: the update is final.
    pub fn commit(&mut self) {
        for (_, b) in self.replaced.drain(..) {
            remove_any(&b);
        }
        self.created.clear();
    }
}

fn move_in(from: &Path, to: &Path) -> Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    // Different volume: copy, then drop the source.
    fs::copy(from, to).map_err(|e| format!("cannot write {}: {e}", to.display()))?;
    let _ = fs::remove_file(from);
    Ok(())
}

/// Moves every file of `staged` into `target`, keeping the old version of each as `.old`. Files in `target` that are
/// not in `staged` (user notes, logs) stay. On failure everything is rolled back and the error returned.
pub fn swap_tree(staged: &Path, target: &Path) -> Result<Journal> {
    let files = list_files(staged)?;
    if files.is_empty() {
        return Err("the update contains no files".into());
    }
    let mut j = Journal::default();
    for rel in &files {
        let (src, dst) = (staged.join(rel), target.join(rel));
        let step = (|| -> Result<()> {
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
            if dst.exists() {
                let bak = old_name(&dst);
                remove_any(&bak);
                fs::rename(&dst, &bak)
                    .map_err(|e| format!("cannot move aside {}: {e}", dst.display()))?;
                j.replaced.push((dst.clone(), bak));
            } else {
                j.created.push(dst.clone());
            }
            move_in(&src, &dst)
        })();
        if let Err(e) = step {
            j.rollback();
            return Err(e);
        }
    }
    Ok(j)
}

/// Replaces the directory `target` (a macOS app bundle) by `new`, keeping the previous one as `target.old`.
pub fn swap_dir(new: &Path, target: &Path) -> Result<Journal> {
    let mut j = Journal::default();
    let bak = old_name(target);
    remove_any(&bak);
    if target.exists() {
        fs::rename(target, &bak)
            .map_err(|e| format!("cannot move {} aside: {e}", target.display()))?;
        j.replaced.push((target.to_path_buf(), bak));
    }
    if let Err(e) = fs::rename(new, target) {
        let msg = format!("cannot move the new version into place: {e}");
        // `created` holds files only; for a directory the replaced entry restores the old one.
        j.rollback();
        return Err(msg);
    }
    Ok(j)
}

/// Removes leftover `*.old` files (and `*.old` directories) under `dir`, best effort.
pub fn cleanup_old(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let is_old = p.extension().is_some_and(|x| x == "old");
        if is_old {
            remove_any(&p);
        } else if e.file_type().is_ok_and(|t| t.is_dir()) && !p.to_string_lossy().ends_with(".app")
        {
            cleanup_old(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("km-swap-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(p: &Path, text: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    fn read(p: &Path) -> String {
        fs::read_to_string(p).unwrap()
    }

    #[test]
    fn swap_replaces_adds_and_keeps_user_files() {
        let d = tmp("ok");
        let (target, staged) = (d.join("app"), d.join("staged"));
        put(&target.join("KeyMate.exe"), "old exe");
        put(&target.join("notes.txt"), "mine");
        put(&staged.join("KeyMate.exe"), "new exe");
        put(&staged.join("docs/new.md"), "doc");
        let mut j = swap_tree(&staged, &target).unwrap();
        assert_eq!(read(&target.join("KeyMate.exe")), "new exe");
        assert_eq!(read(&target.join("KeyMate.exe.old")), "old exe");
        assert_eq!(read(&target.join("docs/new.md")), "doc");
        assert_eq!(read(&target.join("notes.txt")), "mine");
        j.commit();
        assert!(!target.join("KeyMate.exe.old").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn failure_part_way_rolls_everything_back() {
        let d = tmp("rb");
        let (target, staged) = (d.join("app"), d.join("staged"));
        put(&target.join("a.dll"), "old a");
        put(&target.join("b.dll"), "old b");
        put(&staged.join("a.dll"), "new a");
        put(&staged.join("b.dll"), "new b");
        put(&staged.join("zz/c.txt"), "new c");
        // `zz` is a FILE in the target, so creating zz/c.txt fails after a.dll and b.dll were already swapped.
        put(&target.join("zz"), "blocker");
        let err = swap_tree(&staged, &target).unwrap_err();
        assert!(!err.is_empty());
        assert_eq!(read(&target.join("a.dll")), "old a");
        assert_eq!(read(&target.join("b.dll")), "old b");
        assert_eq!(read(&target.join("zz")), "blocker");
        assert!(!target.join("a.dll.old").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn empty_stage_is_refused() {
        let d = tmp("empty");
        fs::create_dir_all(d.join("s")).unwrap();
        assert!(swap_tree(&d.join("s"), &d.join("t")).is_err());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn explicit_rollback_restores_the_old_files() {
        let d = tmp("explicit");
        let (target, staged) = (d.join("app"), d.join("staged"));
        put(&target.join("KeyMate.exe"), "old");
        put(&staged.join("KeyMate.exe"), "new");
        put(&staged.join("extra.txt"), "x");
        let mut j = swap_tree(&staged, &target).unwrap();
        j.rollback();
        assert_eq!(read(&target.join("KeyMate.exe")), "old");
        assert!(!target.join("extra.txt").exists());
        assert!(!target.join("KeyMate.exe.old").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn dir_swap_and_rollback() {
        let d = tmp("dir");
        let (target, new) = (d.join("KeyMate.app"), d.join("new.app"));
        put(&target.join("Contents/x"), "old");
        put(&new.join("Contents/x"), "new");
        let mut j = swap_dir(&new, &target).unwrap();
        assert_eq!(read(&target.join("Contents/x")), "new");
        assert_eq!(read(&d.join("KeyMate.app.old/Contents/x")), "old");
        j.rollback();
        assert_eq!(read(&target.join("Contents/x")), "old");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn dir_swap_failure_keeps_the_old_bundle() {
        let d = tmp("dirfail");
        let target = d.join("KeyMate.app");
        put(&target.join("Contents/x"), "old");
        assert!(swap_dir(&d.join("missing.app"), &target).is_err());
        assert_eq!(read(&target.join("Contents/x")), "old");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn cleanup_removes_old_files() {
        let d = tmp("clean");
        put(&d.join("a.old"), "x");
        put(&d.join("sub/b.dll.old"), "x");
        put(&d.join("keep.dll"), "k");
        cleanup_old(&d);
        assert!(!d.join("a.old").exists() && !d.join("sub/b.dll.old").exists());
        assert!(d.join("keep.dll").exists());
        let _ = fs::remove_dir_all(&d);
    }
}

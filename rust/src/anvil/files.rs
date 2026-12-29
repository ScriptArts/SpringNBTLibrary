//! リージョンのファイルを安全に書き換えるための内部の関数
//!
//! 新しい内容は同じフォルダの一時ファイルに書いてディスクへ同期し、名前を本来の名前に変えて元のファイルを置き換える
//! 元のファイルを直接は書き換えないので、途中で失敗しても元の内容が残る

use std::collections::VecDeque;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{Error, ErrorCode, Result};

/// シンボリックリンクをたどる回数の上限
const MAX_LINKS: usize = 40;

/// 一時ファイルの名前が同じプロセスの中で重ならないように数える
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// ファイルやディレクトリがあるかを調べる
/// 権限が無いなどの理由で調べられない場合はIOにする
pub(super) fn exists(path: &Path) -> Result<bool> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        // 調べられないのと無いのとは区別する
        Err(error) => Err(Error::with_source(
            ErrorCode::Io,
            format!("ファイルを調べられない: {}", path.display()),
            error,
        )),
    }
}

/// シンボリックリンクをたどり、実際に置き換えるファイルのパスを返す
pub(super) fn resolve_link(path: &Path) -> Result<PathBuf> {
    let mut current = path.to_path_buf();

    // リンクが循環していても止まるよう、たどる回数に上限を設ける
    for _ in 0..MAX_LINKS {
        let info = match std::fs::symlink_metadata(&current) {
            Ok(value) => value,
            // まだ無いファイルは、そのままの名前で作る
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(current),
            Err(error) => return Err(error.into()),
        };

        if !info.file_type().is_symlink() {
            return Ok(current);
        }

        let link = std::fs::read_link(&current)?;

        // 相対パスのリンクは、リンクのある実際のディレクトリからたどる
        // Windowsはパスの".."を文字列の上で縮めるので、先にディレクトリのリンクをたどっておく
        let parent = match current.parent() {
            Some(value) if !value.as_os_str().is_empty() => value,
            // 名前だけのパスは、今のディレクトリにある
            _ => Path::new("."),
        };
        current = std::fs::canonicalize(parent)?.join(link);
    }

    Err(Error::new(
        ErrorCode::Io,
        format!("シンボリックリンクをたどれない: {}", path.display()),
    ))
}

/// 既にあるファイルを置き換えてよいかを確かめる
pub(super) fn ensure_replaceable(path: &Path) -> Result<()> {
    if !exists(path)? {
        return Ok(());
    }

    if path.is_dir() {
        return Err(Error::new(
            ErrorCode::Io,
            format!("ディレクトリは置き換えられない: {}", path.display()),
        ));
    }

    // 書き込み禁止のファイルは置き換えないので、書き込み用に開けることを確かめる
    std::fs::OpenOptions::new().write(true).open(path)?;
    Ok(())
}

/// 消すファイルの場所にディレクトリが無いことを確かめる
pub(super) fn ensure_removable(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(info) if info.is_dir() => Err(Error::new(
            ErrorCode::Io,
            format!("ディレクトリは削除できない: {}", path.display()),
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// ファイルがあれば消す
pub(super) fn remove_if_exists(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// すべての内容を一時ファイルに書いてから、並びの順に置き換える
/// 失敗した場合は、残った一時ファイルを消す
pub(super) fn replace(writes: &[(PathBuf, &[u8])]) -> Result<()> {
    let mut temporaries: VecDeque<(PathBuf, &Path)> = VecDeque::new();
    let result = write_and_rename(writes, &mut temporaries);

    // 置き換えに至らなかった一時ファイルを残さない
    for (temporary, _) in &temporaries {
        // 後始末の失敗で、元のエラーを隠さない
        let _ = std::fs::remove_file(temporary);
    }

    result
}

fn write_and_rename<'a>(
    writes: &'a [(PathBuf, &[u8])],
    temporaries: &mut VecDeque<(PathBuf, &'a Path)>,
) -> Result<()> {
    // すべて書き終えるまで、どのファイルも置き換えない
    for (path, data) in writes {
        temporaries.push_back((write_temporary(path, data)?, path.as_path()));
    }

    // 書き終えた順に名前を本来の名前に変えて置き換える
    while let Some((temporary, path)) = temporaries.front() {
        std::fs::rename(temporary, path)?;
        temporaries.pop_front();
    }

    Ok(())
}

/// 置き換え先と同じフォルダの一時ファイルへ書き、ディスクへ同期する
fn write_temporary(path: &Path, data: &[u8]) -> Result<PathBuf> {
    // 置き換える前のファイルがあれば、その所有者と権限を引き継ぐ
    let original = match std::fs::metadata(path) {
        Ok(info) => Some(info),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };

    let temporary = temporary_path(path);
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;

    if let Err(error) = fill(&mut file, original, data) {
        // 書き終えられなかった一時ファイルは消す
        drop(file);
        let _ = std::fs::remove_file(&temporary);
        return Err(error.into());
    }

    Ok(temporary)
}

fn fill(
    file: &mut std::fs::File,
    original: Option<std::fs::Metadata>,
    data: &[u8],
) -> std::io::Result<()> {
    // 置き換える前のファイルがあれば、所有者と権限を引き継ぐ
    if let Some(info) = original {
        // 所有者を変えると権限の一部が消えることがあるので、権限はあとで設定する
        inherit_owner(file, &info);
        // 権限はumaskの影響を受けないよう、作ったあとに設定する
        file.set_permissions(info.permissions())?;
    }

    file.write_all(data)?;
    file.sync_all()
}

/// 一時ファイルの所有者とグループを、置き換える前のファイルに合わせる
/// 変えられないものはそのままにして、書き出しを続ける
#[cfg(unix)]
fn inherit_owner(file: &std::fs::File, original: &std::fs::Metadata) {
    use std::os::unix::fs::{fchown, MetadataExt};

    // 所有者は管理者でなければ変えられないので、失敗したらグループだけを試し直す
    if fchown(file, Some(original.uid()), Some(original.gid())).is_err() {
        // 変えられなくても書き出しは続ける
        let _ = fchown(file, None, Some(original.gid()));
    }
}

/// 所有者はUnixにしか無いので、何もしない
#[cfg(not(unix))]
fn inherit_owner(_file: &std::fs::File, _original: &std::fs::Metadata) {}

/// 置き換え先の名前に、重ならない文字列を足した一時ファイルのパス
fn temporary_path(path: &Path) -> PathBuf {
    let nanos = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.subsec_nanos(),
        Err(_) => 0,
    };
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let mut name = match path.file_name() {
        Some(value) => value.to_os_string(),
        None => std::ffi::OsString::new(),
    };
    name.push(format!(".{:x}-{nanos:x}-{sequence:x}.tmp", std::process::id()));
    path.with_file_name(name)
}

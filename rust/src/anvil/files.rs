//! リージョンのファイルを安全に書き換えるための内部の関数
//!
//! 新しい内容は同じフォルダの一時ファイルに書いてディスクへ同期し、名前を本来の名前に変えて元のファイルを置き換える
//! 元のファイルを直接は書き換えないので、途中で失敗しても元の内容が残る
//! 名前を変えたあとはフォルダも同期し、電源が切れても置き換えが残るようにする
//!
//! リージョンのファイルと`level.dat`の置き換えで使う

use std::collections::VecDeque;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::{Error, ErrorCode, Result};

/// シンボリックリンクをたどる回数の上限
const MAX_LINKS: usize = 40;

/// 一時ファイルの名前が同じプロセスの中で重ならないように数える
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 失敗した操作を試し直す前に待つ時間（ミリ秒）
/// 合わせて約0.6秒で、最初の1回と合わせて7回まで試す
const RETRY_WAITS: [u64; 6] = [10, 20, 40, 80, 160, 320];

/// Windowsで、ほかのプログラムがファイルを開いている間に名前の変更や削除が返すエラー
/// アクセス拒否、共有違反、ロック違反
const WINDOWS_BUSY_ERRORS: [i32; 3] = [5, 32, 33];

/// Windowsで、ほかのプログラムがファイルを開いている間に、書き込み用に開こうとすると返るエラー
/// 共有違反、ロック違反
/// アクセス拒否は書き込み禁止のファイルでいつも起き、試し直すと書き込みのたびに待つので含めない
const WINDOWS_LOCKED_ERRORS: [i32; 2] = [32, 33];

/// 置き換えで使うファイル操作
/// テストでは順番を記録したり失敗させたりするために差し替える
pub(crate) trait FileOps {
    /// Windowsで動いているか
    /// 失敗した操作を試し直すかどうかと、新しいファイルの読み取り専用の属性を外すかどうかを、これで決める
    fn is_windows(&self) -> bool {
        cfg!(windows)
    }

    /// 失敗した操作を試し直す前に待つ
    fn wait(&self, duration: Duration) {
        std::thread::sleep(duration)
    }

    /// 名前を変えて置き換える
    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        rename_over(from, to)
    }

    /// 書き込み用に開けることを確かめる
    /// 開くだけで、内容は変えない
    fn open_for_write(&self, path: &Path) -> std::io::Result<()> {
        std::fs::OpenOptions::new().write(true).open(path)?;
        Ok(())
    }

    /// ファイルを消す
    fn remove_file(&self, path: &Path) -> std::io::Result<()> {
        std::fs::remove_file(path)
    }

    /// フォルダの中の名前の変更や追加を、ディスクへ同期する
    ///
    /// フォルダを開けない環境（Windowsなど）や、同期に対応しないファイルシステムがある
    /// 置き換えは済んでいるので、失敗は無視する
    fn sync_directory(&self, directory: &Path) {
        if let Ok(handle) = std::fs::File::open(directory) {
            // 対応していなければ何もしない
            let _ = handle.sync_all();
        }
    }
}

/// 実際のファイルを操作する
pub(crate) struct Disk;

impl FileOps for Disk {}

/// 名前を変えて置き換える
#[cfg(not(windows))]
fn rename_over(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

/// 名前を変えて置き換える
/// Windowsは読み取り専用の属性があるファイルを置き換えられないので、属性を外してから置き換える
#[cfg(windows)]
fn rename_over(from: &Path, to: &Path) -> std::io::Result<()> {
    let original = clear_read_only(to)?;
    let renamed = std::fs::rename(from, to);

    // 置き換えられなければ、元のファイルに属性を付け直す
    if let (Err(_), Some(permissions)) = (&renamed, original) {
        // 元のエラーを隠さない
        let _ = std::fs::set_permissions(to, permissions);
    }

    renamed
}

/// 読み取り専用の属性があれば外し、外す前の権限を返す
#[cfg(windows)]
fn clear_read_only(path: &Path) -> std::io::Result<Option<std::fs::Permissions>> {
    let original = match std::fs::metadata(path) {
        Ok(info) if info.permissions().readonly() => info.permissions(),
        _ => return Ok(None),
    };
    let mut writable = original.clone();
    writable.set_readonly(false);
    std::fs::set_permissions(path, writable)?;
    Ok(Some(original))
}

/// `operation`を行う
/// Windowsではウイルス対策ソフトなどがファイルを一瞬開いているだけで失敗するので、
/// `busy_errors`の番号で失敗した場合は、少し待って試し直す
fn retrying(
    ops: &dyn FileOps,
    busy_errors: &[i32],
    mut operation: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    // 待つ時間を延ばしながら試し直す
    for wait in RETRY_WAITS {
        let error = match operation() {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        let busy = error.raw_os_error().is_some_and(|code| busy_errors.contains(&code));

        // ほかの環境やほかの種類の失敗は、待っても変わらない
        if !ops.is_windows() || !busy {
            return Err(error);
        }

        ops.wait(Duration::from_millis(wait));
    }

    // 最後に待ったあとの1回
    operation()
}

/// 置き換え先と書き込む内容
pub(crate) struct Replacement<'a> {
    /// 置き換え先
    /// シンボリックリンクはたどってあること
    pub(crate) path: PathBuf,
    /// 書き込む内容
    pub(crate) data: &'a [u8],
    /// 置き換え先がまだ無いときに、所有者と権限を引き継ぐファイル
    pub(crate) attributes_from: Option<PathBuf>,
}

impl<'a> Replacement<'a> {
    /// 置き換える前のファイルがあれば、その所有者と権限を引き継ぐ置き換え
    pub(crate) fn new(path: PathBuf, data: &'a [u8]) -> Replacement<'a> {
        Replacement { path, data, attributes_from: None }
    }
}

/// ファイルやディレクトリがあるかを調べる
/// 権限が無いなどの理由で調べられない場合はIOにする
pub(crate) fn exists(path: &Path) -> Result<bool> {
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

/// リンクをたどった先がフォルダか
/// 権限が無くて調べられない場合はIOにする
pub(crate) fn is_directory(path: &Path) -> Result<bool> {
    Ok(metadata_of(path)?.is_some_and(|info| info.is_dir()))
}

/// リンクをたどった先が通常のファイルか
/// 権限が無くて調べられない場合はIOにする
pub(crate) fn is_regular_file(path: &Path) -> Result<bool> {
    Ok(metadata_of(path)?.is_some_and(|info| info.is_file()))
}

/// リンクをたどった先の情報
/// そのパスに何も無いとみなせる場合は`None`
fn metadata_of(path: &Path) -> Result<Option<std::fs::Metadata>> {
    // 調べられた場合はその情報を返し、失敗はエラーの種類で扱いを分ける
    match std::fs::metadata(path) {
        Ok(info) => Ok(Some(info)),
        // 権限が無くて調べられないのは、無いのとは区別する
        Err(error) if error.kind() == ErrorKind::PermissionDenied => Err(Error::with_source(
            ErrorCode::Io,
            format!("ファイルを調べられない: {}", path.display()),
            error,
        )),
        // 途中がファイルの場合や、ファイル名にできない文字列の場合は、何も無いとみなす
        Err(_) => Ok(None),
    }
}

/// 通常のファイルがあれば`true`、何も無ければ`false`
/// リンクはたどった先で調べる
///
/// フォルダ、FIFO、ソケット、デバイスがある場合と、調べられない場合はIOにする
/// FIFOは開くと止まり、デバイスは空に読めることがあるので、開く前にこれで調べる
pub(super) fn regular_file_exists(path: &Path) -> Result<bool> {
    // 通常のファイルがある場合、何も無い場合、それ以外の場合を分ける
    match std::fs::metadata(path) {
        Ok(info) if info.is_file() => Ok(true),
        Ok(_) => Err(Error::new(
            ErrorCode::Io,
            format!("通常のファイルでない: {}", path.display()),
        )),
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
pub(crate) fn resolve_link(path: &Path) -> Result<PathBuf> {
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
/// Windowsでは、ほかのプログラムが書き込みを共有せずに開いている場合は、少し待って試し直す
pub(super) fn ensure_replaceable(path: &Path, ops: &dyn FileOps) -> Result<()> {
    // まだ無いファイルは、そのまま作れる
    if !regular_file_exists(path)? {
        return Ok(());
    }

    // 書き込み禁止のファイルは置き換えないので、書き込み用に開けることを確かめる
    retrying(ops, &WINDOWS_LOCKED_ERRORS, || ops.open_for_write(path))?;
    Ok(())
}

/// 置き換え先のフォルダに、一時ファイルを作れることを確かめる
/// 置き換えるときと同じ形の重ならない名前で空のファイルを作り、すぐに消す
/// フォルダがまだ無ければ、書き出すときに作るので確かめない
pub(super) fn ensure_temporary_creatable(path: &Path) -> Result<()> {
    // フォルダがまだ無ければ確かめない
    if !exists(parent_of(path))? {
        return Ok(());
    }

    let probe = temporary_path(path);
    std::fs::OpenOptions::new().write(true).create_new(true).open(&probe)?;
    // 作れることは確かめたので、消せなくても失敗にしない
    let _ = std::fs::remove_file(&probe);
    Ok(())
}

/// ファイルがあれば消す
/// Windowsでは、ほかのプログラムが開いているための失敗は、少し待って試し直す
pub(super) fn remove_if_exists(path: &Path, ops: &dyn FileOps) -> Result<()> {
    // もう無いファイルは、消せたものとする
    match retrying(ops, &WINDOWS_BUSY_ERRORS, || ops.remove_file(path)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// ファイルやフォルダが置かれているフォルダ
/// 名前だけの相対パスなら、今のフォルダになる
fn parent_of(path: &Path) -> &Path {
    // 親が空の文字列のときも、今のフォルダとする
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// フォルダを作り、新しく作った分があれば、その親を同期する
pub(super) fn create_directories(directory: &Path, ops: &dyn FileOps) -> std::io::Result<()> {
    // 作る前に、まだ無い階層を下から順に調べる
    let missing: Vec<&Path> = directory
        .ancestors()
        .take_while(|path| !path.as_os_str().is_empty() && !path.exists())
        .collect();
    std::fs::create_dir_all(directory)?;

    // 上の階層から順に、作ったフォルダの名前が残るようにする
    for created in missing.into_iter().rev() {
        ops.sync_directory(parent_of(created));
    }

    Ok(())
}

/// すべての内容を一時ファイルに書いてから、並びの順に置き換える
/// 失敗した場合は、残った一時ファイルを消す
pub(crate) fn replace(writes: &[Replacement<'_>], ops: &dyn FileOps) -> Result<()> {
    let mut temporaries: VecDeque<(PathBuf, &Path)> = VecDeque::new();
    let result = write_and_rename(writes, &mut temporaries, ops);

    // 置き換えに至らなかった一時ファイルを残さない
    for (temporary, _) in &temporaries {
        discard_temporary(temporary, ops);
    }

    result
}

/// 要らなくなった一時ファイルを消す
/// 後始末の失敗で元のエラーを隠さないよう、結果は捨てる
fn discard_temporary(path: &Path, ops: &dyn FileOps) {
    // Windowsは読み取り専用の属性があるファイルを消せない
    #[cfg(windows)]
    let _ = clear_read_only(path);
    let _ = ops.remove_file(path);
}

fn write_and_rename<'a>(
    writes: &'a [Replacement<'_>],
    temporaries: &mut VecDeque<(PathBuf, &'a Path)>,
    ops: &dyn FileOps,
) -> Result<()> {
    // すべて書き終えるまで、どのファイルも置き換えない
    for write in writes {
        temporaries.push_back((write_temporary(write, ops)?, write.path.as_path()));
    }

    let mut directories: Vec<&Path> = Vec::new();

    // 書き終えた順に名前を本来の名前に変えて置き換える
    while let Some((temporary, path)) = temporaries.front() {
        retrying(ops, &WINDOWS_BUSY_ERRORS, || ops.rename(temporary, path))?;
        let directory = parent_of(path);

        // 同じフォルダは一度だけ同期する
        if !directories.contains(&directory) {
            directories.push(directory);
        }

        temporaries.pop_front();
    }

    // 名前の変更をすべて終えてから、置いたフォルダを同期する
    for directory in directories {
        ops.sync_directory(directory);
    }

    Ok(())
}

/// 引き継ぐ元になるファイルの情報
/// ファイルが無ければ`None`
fn attributes_of(path: &Path) -> Result<Option<std::fs::Metadata>> {
    // 無いファイルは`None`にし、調べられないファイルはエラーにする
    match std::fs::metadata(path) {
        Ok(info) => Ok(Some(info)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// 置き換え先と同じフォルダの一時ファイルへ書き、ディスクへ同期する
fn write_temporary(write: &Replacement<'_>, ops: &dyn FileOps) -> Result<PathBuf> {
    let path = write.path.as_path();
    // 置き換える前のファイルがあれば、その所有者と権限を引き継ぐ
    let mut original = attributes_of(path)?;
    let mut drop_read_only = false;

    // 置き換え先が無ければ、指定されたファイルから引き継ぐ
    if original.is_none() {
        // 指定が無ければ、何も引き継がない
        if let Some(source) = &write.attributes_from {
            original = attributes_of(source)?;
            // Windowsの読み取り専用の属性は、新しく作るファイルへは引き継がない
            drop_read_only = ops.is_windows();
        }
    }

    let temporary = temporary_path(path);
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary)?;

    // 内容を書いてディスクへ同期する
    if let Err(error) = fill(&mut file, original, drop_read_only, write.data) {
        // 書き終えられなかった一時ファイルは消す
        drop(file);
        discard_temporary(&temporary, ops);
        return Err(error.into());
    }

    Ok(temporary)
}

// set_readonly(false)はWindowsの場合にだけ呼ぶので、clippyの指摘を抑える
#[allow(clippy::permissions_set_readonly_false)]
fn fill(
    file: &mut std::fs::File,
    original: Option<std::fs::Metadata>,
    drop_read_only: bool,
    data: &[u8],
) -> std::io::Result<()> {
    // 置き換える前のファイルがあれば、所有者と権限を引き継ぐ
    if let Some(info) = original {
        // 所有者を変えると権限の一部が消えることがあるので、権限はあとで設定する
        inherit_owner(file, &info);
        // 権限はumaskの影響を受けないよう、作ったあとに設定する
        let mut permissions = info.permissions();

        // 読み取り専用の属性を引き継がない場合は外す
        if drop_read_only {
            permissions.set_readonly(false);
        }

        file.set_permissions(permissions)?;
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

/// 呼ばれた操作を順に記録する、テスト用のファイル操作
#[cfg(test)]
pub(crate) mod recording {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    use super::{Disk, FileOps};

    /// 操作の記録
    pub(crate) struct Recorder {
        /// 記録するパスの起点
        root: PathBuf,
        /// 呼ばれた順の操作
        pub(crate) events: RefCell<Vec<String>>,
    }

    impl Recorder {
        /// `root`からの相対パスで記録する
        pub(crate) fn new(root: &Path) -> Recorder {
            Recorder { root: root.to_path_buf(), events: RefCell::new(Vec::new()) }
        }

        fn record(&self, operation: &str, path: &Path) {
            // 起点の下のパスは起点からの相対パスで記録する
            let relative = match path.strip_prefix(&self.root) {
                Ok(inner) => inner.to_path_buf(),
                Err(_) => path.to_path_buf(),
            };
            // 区切り文字はOSで違うので、/にそろえる
            let text = relative.to_string_lossy().replace('\\', "/");
            self.events.borrow_mut().push(format!("{operation} {text}"));
        }
    }

    impl FileOps for Recorder {
        fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
            self.record("rename", to);
            Disk.rename(from, to)
        }

        fn remove_file(&self, path: &Path) -> std::io::Result<()> {
            self.record("remove", path);
            Disk.remove_file(path)
        }

        fn sync_directory(&self, directory: &Path) {
            self.record("sync", directory);
            Disk.sync_directory(directory)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    /// 決めた回数だけ名前の変更を失敗させ、待った時間を記録する
    struct BusyFile {
        windows: bool,
        /// 失敗させる回数
        failures: usize,
        /// 失敗で返すエラーの番号
        code: i32,
        attempts: Cell<usize>,
        waits: RefCell<Vec<u128>>,
    }

    impl BusyFile {
        fn new(windows: bool, failures: usize, code: i32) -> BusyFile {
            BusyFile { windows, failures, code, attempts: Cell::new(0), waits: RefCell::new(Vec::new()) }
        }
    }

    impl FileOps for BusyFile {
        fn is_windows(&self) -> bool {
            self.windows
        }

        fn wait(&self, duration: Duration) {
            self.waits.borrow_mut().push(duration.as_millis());
        }

        fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
            self.attempts.set(self.attempts.get() + 1);

            // 決めた回数までは失敗させる
            if self.attempts.get() <= self.failures {
                return Err(std::io::Error::from_raw_os_error(self.code));
            }

            Disk.rename(from, to)
        }
    }

    /// 1つのファイルを置き換え、結果と置き換えたあとのフォルダの中身を返す
    fn replace_once(label: &str, ops: &BusyFile) -> (Result<()>, Vec<(String, Vec<u8>)>) {
        let work =
            std::env::temp_dir().join(format!("springnbt-rename-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("target"), b"old").unwrap();

        let result = replace(&[Replacement::new(work.join("target"), b"new")], ops);

        let files = std::fs::read_dir(&work)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let name = entry.file_name().to_string_lossy().into_owned();
                (name, std::fs::read(entry.path()).unwrap())
            })
            .collect();
        std::fs::remove_dir_all(&work).unwrap();
        (result, files)
    }

    const ALL_WAITS: [u128; 6] = [10, 20, 40, 80, 160, 320];

    #[test]
    fn windowsではほかが開いているための失敗なら間隔を延ばして7回まで試す() {
        // アクセス拒否、共有違反、ロック違反
        for code in [5, 32, 33] {
            let ops = BusyFile::new(true, 6, code);
            let (result, files) = replace_once(&format!("retry-{code}"), &ops);

            result.unwrap();
            assert_eq!(7, ops.attempts.get(), "{code}");
            assert_eq!(ALL_WAITS.to_vec(), *ops.waits.borrow(), "{code}");
            assert_eq!(vec![("target".to_string(), b"new".to_vec())], files, "{code}");
        }
    }

    #[test]
    fn windowsで7回とも失敗すればioになり何も残さない() {
        let ops = BusyFile::new(true, 7, 32);
        let (result, files) = replace_once("give-up", &ops);

        assert_eq!(ErrorCode::Io, result.unwrap_err().code());
        assert_eq!(7, ops.attempts.get());
        assert_eq!(ALL_WAITS.to_vec(), *ops.waits.borrow());
        assert_eq!(vec![("target".to_string(), b"old".to_vec())], files);
    }

    #[test]
    fn ほかの環境やほかの種類の失敗では試し直さない() {
        // Windowsでのほかのエラーと、Windowsでない環境の同じ番号
        for (label, windows, code) in [("other-code", true, 2), ("other-os", false, 5)] {
            let ops = BusyFile::new(windows, 1, code);
            let (result, _) = replace_once(label, &ops);

            assert_eq!(ErrorCode::Io, result.unwrap_err().code(), "{label}");
            assert_eq!(1, ops.attempts.get(), "{label}");
            assert!(ops.waits.borrow().is_empty(), "{label}");
        }
    }
}

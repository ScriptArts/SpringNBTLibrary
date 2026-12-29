//! ワールドとチャンクの、データを失わないための振る舞い
//!
//! 他言語版と同じ検証項目を持つ

use std::path::{Path, PathBuf};

use spring_nbt_library::anvil::{RegionFile, RegionFileMode, ChunkCompression};
use spring_nbt_library::error::{ErrorCode, Result};
use spring_nbt_library::nbt::tag::{NbtCompound, NbtList, NbtString, NbtTag, TagType};
use spring_nbt_library::nbt::{
    read_file, write_bytes, write_file, NamedTag, NbtReadOptions, NbtWriteOptions,
};
use spring_nbt_library::world::{
    BitStorage, BlockState, Chunk, ChunkReadOptions, ChunkWriteOptions, Cuboid, Dimension,
    MinecraftWorld, PalettedContainer, VersionMismatchAction, WorldOpenOptions,
};
use spring_nbt_library::TARGET_DATA_VERSION;

fn block(text: &str) -> BlockState {
    BlockState::parse(text).unwrap()
}

fn text(value: &str) -> NbtTag {
    NbtTag::String(NbtString::new(value))
}

fn string_list(values: &[&str]) -> NbtTag {
    let mut result = NbtList::with_element_type(TagType::String);

    // 渡された順に積む
    for value in values {
        result.push(text(value)).unwrap();
    }

    NbtTag::List(result)
}

fn position_entry(id: &str, x: i32, y: i32, z: i32) -> NbtCompound {
    let mut entry = NbtCompound::new();
    entry.set_string("id", id);
    entry.set_int("x", x);
    entry.set_int("y", y);
    entry.set_int("z", z);
    entry
}

fn compound_list(entries: Vec<NbtCompound>) -> NbtTag {
    let mut result = NbtList::with_element_type(TagType::Compound);

    // 渡された順に積む
    for entry in entries {
        result.push(NbtTag::Compound(entry)).unwrap();
    }

    NbtTag::List(result)
}

/// Y=0のセクション1つを持つ26.3のチャンクを作る
/// ブロックはすべて石、バイオームは平原
fn chunk_nbt_versioned(chunk_x: i32, chunk_z: i32, data_version: i32) -> NbtCompound {
    let mut block_states = NbtCompound::new();
    block_states.set("palette", string_list(&["minecraft:stone"]));
    let mut biomes = NbtCompound::new();
    biomes.set("palette", string_list(&["minecraft:plains"]));

    let mut section = NbtCompound::new();
    section.set_byte("Y", 0);
    section.set("block_states", NbtTag::Compound(block_states));
    section.set("biomes", NbtTag::Compound(biomes));

    let mut root = NbtCompound::new();
    root.set_int("DataVersion", data_version);
    root.set_int("xPos", chunk_x);
    root.set_int("zPos", chunk_z);
    root.set_int("yPos", 0);
    root.set_string("Status", "minecraft:full");
    root.set("sections", compound_list(vec![section]));
    root
}

fn chunk_nbt(chunk_x: i32, chunk_z: i32) -> NbtCompound {
    chunk_nbt_versioned(chunk_x, chunk_z, 5023)
}

fn load(nbt: NbtCompound) -> Chunk {
    Chunk::from_nbt(nbt, &ChunkReadOptions::default()).unwrap()
}

fn written(chunk: &Chunk) -> NbtCompound {
    chunk.to_nbt(&ChunkWriteOptions::default()).unwrap()
}

fn temp_world(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("springnbt-behavior-{name}-{}", std::process::id()));

    // 前回の残りがあれば消してから作る
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn write_level(directory: &Path, data_version: i32, fill: impl FnOnce(&mut NbtCompound)) {
    let mut data = NbtCompound::new();
    data.set_int("DataVersion", data_version);
    fill(&mut data);

    let mut root = NbtCompound::new();
    root.set("Data", NbtTag::Compound(data));
    write_file(
        directory.join("level.dat"),
        &NamedTag::new("", root),
        &NbtWriteOptions::default(),
    )
    .unwrap();
}

fn overworld_region(directory: &Path) -> PathBuf {
    directory.join("dimensions/minecraft/overworld/region")
}

fn region_path(directory: &Path, slot_x: i32, slot_z: i32) -> PathBuf {
    overworld_region(directory).join(format!("r.{}.{}.mca", slot_x >> 5, slot_z >> 5))
}

fn write_chunk(directory: &Path, slot_x: i32, slot_z: i32, nbt: &NbtCompound) {
    std::fs::create_dir_all(overworld_region(directory)).unwrap();
    let mut file =
        RegionFile::open(region_path(directory, slot_x, slot_z), RegionFileMode::ReadWrite).unwrap();
    file.write_chunk(slot_x, slot_z, nbt, ChunkCompression::Zlib).unwrap();
    file.close().unwrap();
}

fn read_slot(directory: &Path, slot_x: i32, slot_z: i32) -> NbtCompound {
    let file =
        RegionFile::open(region_path(directory, slot_x, slot_z), RegionFileMode::ReadOnly).unwrap();
    file.read_chunk(slot_x, slot_z).unwrap().unwrap()
}

fn make_world(name: &str, chunks: &[(i32, i32)]) -> PathBuf {
    let work = temp_world(name);
    write_level(&work, 5023, |_| {});

    // 指定の位置にチャンクを置く
    for (x, z) in chunks {
        write_chunk(&work, *x, *z, &chunk_nbt(*x, *z));
    }

    work
}

fn open_writable(directory: &Path) -> MinecraftWorld {
    let options = WorldOpenOptions {
        writable: true,
        chunk_read: ChunkReadOptions {
            on_version_mismatch: VersionMismatchAction::Ignore,
            ..ChunkReadOptions::default()
        },
        ..WorldOpenOptions::default()
    };
    MinecraftWorld::open(directory, options).unwrap()
}

fn open_readonly(directory: &Path) -> MinecraftWorld {
    MinecraftWorld::open(directory, WorldOpenOptions::default()).unwrap()
}

fn code_of<T>(result: Result<T>) -> ErrorCode {
    match result {
        Ok(_) => panic!("エラーにならなかった"),
        Err(error) => error.code(),
    }
}

fn block_at(world: &mut MinecraftWorld, x: i32, y: i32, z: i32) -> BlockState {
    let dimension = world.dimension("overworld").unwrap().unwrap();
    dimension.get_block(x, y, z).unwrap().unwrap()
}

fn list_len(chunk: &Chunk, key: &str) -> usize {
    written(chunk).get_list(key).unwrap().len()
}

fn dimension_region_path(
    directory: &Path,
    dimension_id: &str,
    slot_x: i32,
    slot_z: i32,
) -> PathBuf {
    let (namespace, name) = dimension_id.split_once(':').unwrap();
    directory
        .join("dimensions")
        .join(namespace)
        .join(name)
        .join("region")
        .join(format!("r.{}.{}.mca", slot_x >> 5, slot_z >> 5))
}

fn write_dimension_chunk(directory: &Path, dimension_id: &str, slot_x: i32, slot_z: i32) {
    let path = dimension_region_path(directory, dimension_id, slot_x, slot_z);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = RegionFile::open(path, RegionFileMode::ReadWrite).unwrap();
    file.write_chunk(slot_x, slot_z, &chunk_nbt(slot_x, slot_z), ChunkCompression::Zlib).unwrap();
    file.close().unwrap();
}

/// ディスクに書かれているブロックを、ワールドを通さずに読む
fn block_on_disk(directory: &Path, dimension_id: &str, x: i32, y: i32, z: i32) -> BlockState {
    let path = dimension_region_path(directory, dimension_id, x >> 4, z >> 4);
    let file = RegionFile::open(path, RegionFileMode::ReadOnly).unwrap();
    let chunk = load(file.read_chunk(x >> 4, z >> 4).unwrap().unwrap());
    chunk.get_block(x & 15, y, z & 15).unwrap().unwrap()
}

/// 読み込んだあとのリージョンファイルをディレクトリに置き換えて、書き出せなくする
fn block_region(path: &Path) {
    std::fs::rename(path, path.with_extension("aside")).unwrap();
    std::fs::create_dir(path).unwrap();
}

/// [`block_region`]で置き換えたリージョンファイルを元に戻す
fn unblock_region(path: &Path) {
    std::fs::remove_dir(path).unwrap();
    std::fs::rename(path.with_extension("aside"), path).unwrap();
}

// ------------------------------------------------------------------
// ブロックを置き換えたときの付随データ
// ------------------------------------------------------------------

#[test]
fn 同じ種類のブロックの状態を変えても付随データは残る() {
    let mut first = load(chunk_nbt(0, 0));
    first.set_block(1, 2, 3, "minecraft:chest[facing=north]").unwrap();
    let mut nbt = written(&first);
    nbt.set("block_entities", compound_list(vec![position_entry("minecraft:chest", 1, 2, 3)]));
    nbt.set("block_ticks", compound_list(vec![position_entry("minecraft:chest", 1, 2, 3)]));
    nbt.set("fluid_ticks", compound_list(vec![position_entry("minecraft:water", 1, 2, 3)]));
    let mut chunk = load(nbt);

    chunk.set_block(1, 2, 3, "minecraft:chest[facing=east]").unwrap();

    assert!(chunk.is_modified());
    assert_eq!(Some(block("minecraft:chest[facing=east]")), chunk.get_block(1, 2, 3).unwrap());
    assert_eq!(1, list_len(&chunk, "block_entities"));
    assert_eq!(1, list_len(&chunk, "block_ticks"));
    assert_eq!(1, list_len(&chunk, "fluid_ticks"));

    // 別の種類へ置き換えれば取り除く
    chunk.set_block(1, 2, 3, "minecraft:dirt").unwrap();
    assert_eq!(0, list_len(&chunk, "block_entities"));
    assert_eq!(0, list_len(&chunk, "block_ticks"));
    assert_eq!(0, list_len(&chunk, "fluid_ticks"));
}

#[test]
fn 座標がintでない付随データは触らずに残す() {
    let mut nbt = chunk_nbt(0, 0);
    let mut short_y = position_entry("minecraft:sign", 1, 2, 3);
    short_y.set("y", NbtTag::Short(2));
    let mut no_z = NbtCompound::new();
    no_z.set_string("id", "minecraft:barrel");
    no_z.set_int("x", 1);
    no_z.set_int("y", 2);
    nbt.set(
        "block_entities",
        compound_list(vec![short_y, position_entry("minecraft:chest", 1, 2, 3), no_z]),
    );
    let mut chunk = load(nbt);

    chunk.set_block(1, 2, 3, "minecraft:dirt").unwrap();

    assert!(chunk.is_modified());
    let result = written(&chunk);
    let remaining: Vec<&str> = result
        .get_list("block_entities")
        .unwrap()
        .iter()
        .map(|entry| match entry {
            NbtTag::Compound(compound) => compound.get_string("id").unwrap(),
            _ => panic!("compoundでない"),
        })
        .collect();
    assert_eq!(vec!["minecraft:sign", "minecraft:barrel"], remaining);
}

#[test]
fn 付随データがリストでなければチャンクを変えない() {
    let mut nbt = chunk_nbt(0, 0);
    nbt.set_int("block_entities", 1);
    let mut chunk = load(nbt);

    let code = code_of(chunk.set_block(1, 2, 3, "minecraft:dirt"));

    assert_eq!(ErrorCode::UnexpectedTagType, code);
    assert_eq!(Some(block("minecraft:stone")), chunk.get_block(1, 2, 3).unwrap());
    assert!(!chunk.is_modified());
}

// ------------------------------------------------------------------
// 変更の検出
// ------------------------------------------------------------------

fn blocks(chunk: &mut Chunk) -> &mut PalettedContainer {
    chunk.section_mut(0).unwrap().block_states_mut().unwrap()
}

#[test]
fn コンテナを直接書き換えると変更とみなす() {
    let mut chunk = load(chunk_nbt(0, 0));
    assert!(!chunk.is_modified());

    // 同じ値を書くだけなら中身は変わらない
    blocks(&mut chunk).fill(text("minecraft:stone"));
    blocks(&mut chunk).set(5, text("minecraft:stone")).unwrap();
    assert!(!chunk.is_modified());

    blocks(&mut chunk).set(5, text("minecraft:dirt")).unwrap();
    assert!(chunk.is_modified());

    chunk.set_is_modified(false);
    assert!(!chunk.is_modified());

    blocks(&mut chunk).set(5, text("minecraft:dirt")).unwrap();
    assert!(!chunk.is_modified());

    blocks(&mut chunk).fill(text("minecraft:glass"));
    assert!(chunk.is_modified());

    chunk.set_is_modified(false);
    chunk
        .section_mut(0)
        .unwrap()
        .biomes_mut()
        .unwrap()
        .fill(text("minecraft:desert"));
    assert!(chunk.is_modified());
}

#[test]
fn compactで要素が減ると変更とみなす() {
    let mut chunk = load(chunk_nbt(0, 0));
    blocks(&mut chunk).set(0, text("minecraft:dirt")).unwrap();
    blocks(&mut chunk).set(0, text("minecraft:stone")).unwrap();
    chunk.set_is_modified(false);

    chunk.compact().unwrap();
    assert!(chunk.is_modified());
    assert_eq!(1, blocks(&mut chunk).palette().len());

    // 捨てる要素が無ければ変わらない
    chunk.set_is_modified(false);
    chunk.compact().unwrap();
    assert!(!chunk.is_modified());
}

#[test]
fn コンテナを直接書き換えた内容はflushで保存される() {
    let work = make_world("direct", &[(0, 0)]);

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();
        let chunk = dimension.chunk_mut(0, 0).unwrap().unwrap();
        blocks(chunk).fill(text("minecraft:glass"));
        world.close().unwrap();
    }

    let mut world = open_readonly(&work);
    assert_eq!(block("minecraft:glass"), block_at(&mut world, 0, 0, 0));
    std::fs::remove_dir_all(&work).unwrap();
}

// ------------------------------------------------------------------
// 書き戻しとチャンクのキャッシュ
// ------------------------------------------------------------------

#[test]
fn save_chunkのあとのchunkは書いた内容を返し続きの編集も保存される() {
    let work = make_world("cache", &[(0, 0)]);

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();
        assert_eq!(Some(block("minecraft:stone")), dimension.get_block(1, 0, 1).unwrap());
        let nbt = dimension.region_folder().unwrap().unwrap().read_chunk(0, 0).unwrap().unwrap();
        let mut other = load(nbt);
        other.set_block(1, 0, 1, "minecraft:dirt").unwrap();

        dimension.save_chunk(&other).unwrap();

        assert!(!dimension.chunk(0, 0).unwrap().unwrap().is_modified());
        assert_eq!(Some(block("minecraft:dirt")), dimension.get_block(1, 0, 1).unwrap());
        dimension.set_block(2, 0, 2, "minecraft:glass").unwrap();
        world.close().unwrap();
    }

    let mut world = open_readonly(&work);
    assert_eq!(block("minecraft:dirt"), block_at(&mut world, 1, 0, 1));
    assert_eq!(block("minecraft:glass"), block_at(&mut world, 2, 0, 2));
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn save_chunkは書いた位置のキャッシュを外し次のchunkはリージョンから読み直す() {
    let work = make_world("reread", &[(0, 0)]);

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();

        // from_nbtで作ったチャンクと、chunkが返したチャンクの複製の両方で確かめる
        for from_dimension in [false, true] {
            let mut saved = load(chunk_nbt(0, 0));
            // 2回目は、キャッシュにある同じ位置のチャンクの複製を書く
            if from_dimension {
                saved = dimension.chunk(0, 0).unwrap().unwrap().clone();
            }

            saved.set_block(1, 0, 1, "minecraft:dirt").unwrap();
            dimension.save_chunk(&saved).unwrap();

            // 引数は&Chunkなので、渡したチャンクの変更の印は下りない
            assert!(saved.is_modified());

            // リージョンの内容だけを差し替えると、次のchunkは差し替えた内容を読む
            let mut replaced = load(chunk_nbt(0, 0));
            replaced.set_block(1, 0, 1, "minecraft:glass").unwrap();
            let folder = dimension.region_folder().unwrap().unwrap();
            folder.write_chunk_nbt(0, 0, &written(&replaced)).unwrap();

            let found = dimension.get_block(1, 0, 1).unwrap();
            assert_eq!(Some(block("minecraft:glass")), found, "{from_dimension}");
            assert!(!dimension.chunk(0, 0).unwrap().unwrap().is_modified());
        }

        world.close().unwrap();
    }

    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn save_chunkがリージョンへ書けなければキャッシュを変えない() {
    let work = make_world("save-failed", &[(0, 0)]);

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();
        let mut chunk = dimension.chunk(0, 0).unwrap().unwrap().clone();
        chunk.set_block(1, 0, 1, "minecraft:dirt").unwrap();
        dimension.region_folder().unwrap().unwrap().close().unwrap();

        assert_eq!(ErrorCode::InvalidArgument, code_of(dimension.save_chunk(&chunk)));

        // キャッシュに残っていれば、閉じたフォルダを読まずに返る
        assert_eq!(Some(block("minecraft:stone")), dimension.get_block(1, 0, 1).unwrap());
    }

    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn 未保存の変更がある位置へ別のチャンクをsave_chunkするとinvalid_argument() {
    let work = make_world("pending", &[(0, 0)]);

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();
        dimension.set_block(1, 0, 1, "minecraft:dirt").unwrap();
        let nbt = dimension.region_folder().unwrap().unwrap().read_chunk(0, 0).unwrap().unwrap();
        let mut other = load(nbt);
        other.set_block(2, 0, 2, "minecraft:glass").unwrap();

        assert_eq!(ErrorCode::InvalidArgument, code_of(dimension.save_chunk(&other)));
        assert_eq!(Some(block("minecraft:stone")), dimension.get_block(2, 0, 2).unwrap());

        // 書き戻したあとは置き換えられる
        dimension.flush().unwrap();
        dimension.save_chunk(&other).unwrap();
        world.close().unwrap();
    }

    let mut world = open_readonly(&work);
    assert_eq!(block("minecraft:glass"), block_at(&mut world, 2, 0, 2));
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn flushはxposとzposでなく読んだ位置へ書き戻す() {
    let work = make_world("slot", &[(1, 0)]);
    write_chunk(&work, 0, 0, &chunk_nbt(1, 0));
    let untouched = read_slot(&work, 1, 0);

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();
        dimension.set_block(1, 0, 1, "minecraft:dirt").unwrap();
        world.close().unwrap();
    }

    assert_eq!(untouched, read_slot(&work, 1, 0));
    let saved = load(read_slot(&work, 0, 0));
    assert_eq!(Some(block("minecraft:dirt")), saved.get_block(1, 0, 1).unwrap());
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn 読んだチャンクのsave_chunkも読んだ位置へ書く() {
    let work = make_world("save-slot", &[(1, 0)]);
    write_chunk(&work, 0, 0, &chunk_nbt(1, 0));
    let untouched = read_slot(&work, 1, 0);

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();
        // 借用の都合でキャッシュのチャンクは渡せないので、複製を渡す
        let mut chunk = dimension.chunk(0, 0).unwrap().unwrap().clone();
        chunk.set_block(1, 0, 1, "minecraft:dirt").unwrap();
        dimension.save_chunk(&chunk).unwrap();
        world.close().unwrap();
    }

    assert_eq!(untouched, read_slot(&work, 1, 0));
    let saved = load(read_slot(&work, 0, 0));
    assert_eq!(Some(block("minecraft:dirt")), saved.get_block(1, 0, 1).unwrap());
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn 読んだあとにxposを書き換えたチャンクのsave_chunkは書き換えた位置へ書く() {
    let work = make_world("save-moved", &[(0, 0)]);
    let untouched = read_slot(&work, 0, 0);

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();
        // RustのChunkは元のNBTを書き換えられないので、書き出したNBTから作り直す
        let chunk = dimension.chunk(0, 0).unwrap().unwrap();
        let mut nbt = chunk.to_nbt(&ChunkWriteOptions::default()).unwrap();
        nbt.set_int("xPos", 5);
        let mut moved = load(nbt);
        moved.set_block(1, 0, 1, "minecraft:dirt").unwrap();
        dimension.save_chunk(&moved).unwrap();
        world.close().unwrap();
    }

    assert_eq!(untouched, read_slot(&work, 0, 0));
    let saved = load(read_slot(&work, 5, 0));
    assert_eq!(5, saved.x().unwrap());
    assert_eq!(Some(block("minecraft:dirt")), saved.get_block(1, 0, 1).unwrap());
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn flushに失敗しても変更は残りやり直せば書ける() {
    let slots: Vec<(i32, i32)> = (0..32).map(|x| (x, 0)).collect();
    let work = make_world("retry", &slots);
    // 1.13より前のチャンクは、書き戻そうとすると必ず失敗する
    write_chunk(&work, 40, 0, &chunk_nbt_versioned(40, 0, 1400));

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();

        for (x, _) in &slots {
            dimension.set_block(x * 16, 0, 0, "minecraft:dirt").unwrap();
        }

        dimension.chunk_mut(40, 0).unwrap().unwrap().set_is_modified(true);
        assert_eq!(ErrorCode::UnsupportedDataVersion, code_of(dimension.flush()));

        dimension.chunk_mut(40, 0).unwrap().unwrap().set_is_modified(false);
        dimension.flush().unwrap();
        world.close().unwrap();
    }

    let mut world = open_readonly(&work);

    for (x, _) in &slots {
        assert_eq!(block("minecraft:dirt"), block_at(&mut world, x * 16, 0, 0), "{x}");
    }

    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn 閉じた次元は取り直すと使える() {
    let work = make_world("reopen", &[(0, 0)]);
    let mut world = open_readonly(&work);

    {
        let dimension = world.dimension("overworld").unwrap().unwrap();
        assert_eq!(Some(block("minecraft:stone")), dimension.get_block(0, 0, 0).unwrap());
        dimension.close().unwrap();
    }

    assert_eq!(block("minecraft:stone"), block_at(&mut world, 0, 0, 0));
    std::fs::remove_dir_all(&work).unwrap();
}

// ------------------------------------------------------------------
// 別の次元やワールドへの写し
// ------------------------------------------------------------------

/// オーバーワールドとネザーを持つワールドを作る
/// 写し元にあたるオーバーワールドには、目印のガラスを置く
fn make_copy_world(name: &str) -> PathBuf {
    let work = make_world(name, &[]);
    write_dimension_chunk(&work, Dimension::THE_NETHER, 0, 0);
    let mut marked = load(chunk_nbt(0, 0));
    marked.set_block(5, 0, 5, "minecraft:glass").unwrap();
    write_chunk(&work, 0, 0, &written(&marked));
    work
}

/// overworldのチャンク（0, 0）をthe_netherへ写す
/// 2つの次元は同時に借りられないので、写し元の複製を取ってから写し先を借りる
fn copy_to_nether(world: &mut MinecraftWorld) {
    let overworld = world.dimension("overworld").unwrap().unwrap();
    let chunk = overworld.chunk(0, 0).unwrap().unwrap().clone();
    let nether = world.dimension("the_nether").unwrap().unwrap();
    nether.save_chunk(&chunk).unwrap();
}

#[test]
fn 別の次元へ写したあと写し先だけを編集すると写し先だけが変わる() {
    let work = make_copy_world("copy-destination");

    {
        let mut world = open_writable(&work);
        copy_to_nether(&mut world);
        let nether = world.dimension("the_nether").unwrap().unwrap();
        nether.set_block(1, 0, 1, "minecraft:dirt").unwrap();
        world.close().unwrap();
    }

    let source = Dimension::OVERWORLD;
    let destination = Dimension::THE_NETHER;
    assert_eq!(block("minecraft:stone"), block_on_disk(&work, source, 1, 0, 1));
    assert_eq!(block("minecraft:dirt"), block_on_disk(&work, destination, 1, 0, 1));
    assert_eq!(block("minecraft:glass"), block_on_disk(&work, destination, 5, 0, 5));
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn 別の次元へ写したあと写し元だけを編集すると写し先は写した時点のまま() {
    // 次元を取得した順を変えても同じ結果になる
    for first in [Dimension::OVERWORLD, Dimension::THE_NETHER] {
        let work = make_copy_world("copy-source");

        {
            let mut world = open_writable(&work);
            world.dimension(first).unwrap().unwrap();
            copy_to_nether(&mut world);
            let overworld = world.dimension("overworld").unwrap().unwrap();
            overworld.set_block(1, 0, 1, "minecraft:dirt").unwrap();
            world.close().unwrap();
        }

        let source = Dimension::OVERWORLD;
        let destination = Dimension::THE_NETHER;
        assert_eq!(block("minecraft:dirt"), block_on_disk(&work, source, 1, 0, 1), "{first}");
        assert_eq!(block("minecraft:stone"), block_on_disk(&work, destination, 1, 0, 1), "{first}");
        assert_eq!(block("minecraft:glass"), block_on_disk(&work, destination, 5, 0, 5), "{first}");
        std::fs::remove_dir_all(&work).unwrap();
    }
}

#[test]
fn 別のワールドへ写したあとはどちらを先に閉じても編集が混ざらない() {
    // 閉じる順を入れ替えて確かめる
    for source_first in [true, false] {
        let source_work = make_copy_world("copy-from");
        let destination_work = make_world("copy-to", &[(0, 0)]);

        {
            let mut source = open_writable(&source_work);
            let mut destination = open_writable(&destination_work);
            let from = source.dimension("overworld").unwrap().unwrap();
            let chunk = from.chunk(0, 0).unwrap().unwrap().clone();
            let to = destination.dimension("overworld").unwrap().unwrap();
            to.save_chunk(&chunk).unwrap();
            to.set_block(2, 0, 2, "minecraft:cobblestone").unwrap();
            from.set_block(1, 0, 1, "minecraft:dirt").unwrap();

            // 指定の順に閉じる
            if source_first {
                source.close().unwrap();
                destination.close().unwrap();
            } else {
                destination.close().unwrap();
                source.close().unwrap();
            }
        }

        let id = Dimension::OVERWORLD;
        assert_eq!(block("minecraft:dirt"), block_on_disk(&source_work, id, 1, 0, 1));
        assert_eq!(block("minecraft:stone"), block_on_disk(&source_work, id, 2, 0, 2));
        assert_eq!(block("minecraft:stone"), block_on_disk(&destination_work, id, 1, 0, 1));
        assert_eq!(block("minecraft:cobblestone"), block_on_disk(&destination_work, id, 2, 0, 2));
        assert_eq!(block("minecraft:glass"), block_on_disk(&destination_work, id, 5, 0, 5));
        std::fs::remove_dir_all(&source_work).unwrap();
        std::fs::remove_dir_all(&destination_work).unwrap();
    }
}

#[test]
fn 未保存の変更があるまま写すと写し元と写し先の両方に保存される() {
    let work = make_copy_world("copy-unsaved");

    {
        let mut world = open_writable(&work);
        let overworld = world.dimension("overworld").unwrap().unwrap();
        overworld.set_block(1, 0, 1, "minecraft:dirt").unwrap();
        copy_to_nether(&mut world);
        world.close().unwrap();
    }

    assert_eq!(block("minecraft:dirt"), block_on_disk(&work, Dimension::OVERWORLD, 1, 0, 1));
    assert_eq!(block("minecraft:dirt"), block_on_disk(&work, Dimension::THE_NETHER, 1, 0, 1));
    std::fs::remove_dir_all(&work).unwrap();
}

// ------------------------------------------------------------------
// 書き出しに失敗したときのflushとclose
// ------------------------------------------------------------------

#[test]
fn flushは1つのチャンクで失敗しても残りをすべて書き戻す() {
    let slots: Vec<(i32, i32)> = (0..32).map(|x| (x, 0)).collect();
    let work = make_world("flush-rest", &slots);
    // 1.13より前のチャンクは、書き戻そうとすると必ず失敗する
    // 失敗するチャンクはリージョン(-1, 0)に置くので、書き戻す順の先頭になる
    write_chunk(&work, -8, 0, &chunk_nbt_versioned(-8, 0, 1400));

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();

        // 正しいチャンクをすべて書き換える
        for (x, _) in &slots {
            dimension.set_block(x * 16, 0, 0, "minecraft:dirt").unwrap();
        }

        dimension.chunk_mut(-8, 0).unwrap().unwrap().set_is_modified(true);
        assert_eq!(ErrorCode::UnsupportedDataVersion, code_of(dimension.flush()));

        // 書けたチャンクは印が下り、書けなかったチャンクは印が残る
        for (x, _) in &slots {
            assert!(!dimension.chunk(*x, 0).unwrap().unwrap().is_modified(), "{x}");
        }

        assert!(dimension.chunk(-8, 0).unwrap().unwrap().is_modified());

        // 書けたチャンクは、ディスクにも反映されている
        for (x, _) in &slots {
            let found = block_on_disk(&work, Dimension::OVERWORLD, x * 16, 0, 0);
            assert_eq!(block("minecraft:dirt"), found, "{x}");
        }
    }

    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn flushはリージョンごとにまとめた順に書き戻して最初のエラーを返す() {
    // リージョンのz、x、チャンクのz、xの順なら、（31, 30）が最初になる
    // ほかの3つは、別の並べ方をしたときに最初になる位置に置く
    let failing = [(31, 30, 1400), (0, 31, 1300), (32, 0, 1200), (-32, 32, 1100)];
    let work = make_world("flush-order", &[]);

    // 1.13より前のチャンクは書き戻しに失敗するので、エラーの文でどれが先かが分かる
    for (x, z, data_version) in failing {
        write_chunk(&work, x, z, &chunk_nbt_versioned(x, z, data_version));
    }

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();

        // すべてに変更の印を立てる
        for (x, z, _) in failing {
            dimension.chunk_mut(x, z).unwrap().unwrap().set_is_modified(true);
        }

        let error = dimension.flush().unwrap_err();
        assert!(error.message().contains("DataVersion 1400のチャンク"), "{error}");
    }

    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn flushは地形のリージョンが書けなくてもentitiesとpoiを書き出す() {
    let work = make_world("flush-folders", &[(0, 0)]);
    let overworld = overworld_region(&work).parent().unwrap().to_path_buf();
    let terrain = region_path(&work, 0, 0);
    let mut extra = NbtCompound::new();
    extra.set_int("Value", 1);

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();
        dimension.set_block(1, 0, 1, "minecraft:dirt").unwrap();
        let entities = dimension.entity_folder().unwrap().unwrap();
        entities.write_chunk_nbt(0, 0, &extra).unwrap();
        let poi = dimension.poi_folder().unwrap().unwrap();
        poi.write_chunk_nbt(0, 0, &extra).unwrap();
        block_region(&terrain);

        assert_eq!(ErrorCode::Io, code_of(dimension.flush()));

        // entitiesとpoiは、closeや破棄を待たず、flushの直後に書かれている
        for name in ["entities", "poi"] {
            let path = overworld.join(name).join("r.0.0.mca");
            let file = RegionFile::open(path, RegionFileMode::ReadOnly).unwrap();
            assert_eq!(Some(extra.clone()), file.read_chunk(0, 0).unwrap(), "{name}");
        }

        unblock_region(&terrain);
    }

    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn 追い出せないリージョンがあってもflushは残りのリージョンを書き出す() {
    // 同時に開いておける8件を超える12リージョンに、1つずつチャンクを置く
    let slots: Vec<(i32, i32)> = (0..12).map(|region| (region * 32, 0)).collect();
    let work = make_world("flush-evict", &slots);
    let oldest = region_path(&work, 0, 0);

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();

        // 最初に書き戻す(0, 0)は最後に読み、そのリージョンを開いたままにしておく
        for (x, _) in slots.iter().rev() {
            dimension.set_block(x * 16, 0, 0, "minecraft:dirt").unwrap();
        }

        block_region(&oldest);
        assert_eq!(ErrorCode::Io, code_of(dimension.flush()));
        assert!(dimension.region_folder().unwrap().unwrap().cached_region_count() <= 8);

        // 書けないリージョンのほかは、すべてディスクに反映されている
        for (x, _) in &slots[1..] {
            let found = block_on_disk(&work, Dimension::OVERWORLD, x * 16, 0, 0);
            assert_eq!(block("minecraft:dirt"), found, "{x}");
        }

        // 書けるようにして呼び直すと、残りも書かれる
        unblock_region(&oldest);
        dimension.flush().unwrap();
        let found = block_on_disk(&work, Dimension::OVERWORLD, 0, 0, 0);
        assert_eq!(block("minecraft:dirt"), found);
    }

    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn 次元のcloseは失敗しても残りのフォルダを書き出し呼び直せる() {
    let work = make_world("dimension-close", &[(0, 0)]);
    let overworld = overworld_region(&work).parent().unwrap().to_path_buf();
    let terrain = region_path(&work, 0, 0);
    let mut extra = NbtCompound::new();
    extra.set_int("Value", 1);

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();
        dimension.set_block(1, 0, 1, "minecraft:dirt").unwrap();
        let entities = dimension.entity_folder().unwrap().unwrap();
        entities.write_chunk_nbt(0, 0, &extra).unwrap();
        let poi = dimension.poi_folder().unwrap().unwrap();
        poi.write_chunk_nbt(0, 0, &extra).unwrap();
        block_region(&terrain);

        assert_eq!(ErrorCode::Io, code_of(dimension.close()));

        // 書けるフォルダは書き出されている
        for name in ["entities", "poi"] {
            let path = overworld.join(name).join("r.0.0.mca");
            let file = RegionFile::open(path, RegionFileMode::ReadOnly).unwrap();
            assert_eq!(Some(extra.clone()), file.read_chunk(0, 0).unwrap(), "{name}");
        }

        // 閉じ終わったフォルダは手放すので、取り直すとリージョンを1つも開いていないフォルダが返る
        let entities = dimension.entity_folder().unwrap().unwrap();
        assert_eq!(0, entities.cached_region_count());
        assert_eq!(Some(extra.clone()), entities.read_chunk(0, 0).unwrap());
        let poi = dimension.poi_folder().unwrap().unwrap();
        assert_eq!(0, poi.cached_region_count());
        assert_eq!(Some(extra.clone()), poi.read_chunk(0, 0).unwrap());

        // 閉じた扱いになっていないので、続けて編集できる
        dimension.set_block(2, 0, 2, "minecraft:glass").unwrap();
        unblock_region(&terrain);
        dimension.close().unwrap();
        assert_eq!(ErrorCode::InvalidArgument, code_of(dimension.chunk(0, 0)));
    }

    assert_eq!(block("minecraft:dirt"), block_on_disk(&work, Dimension::OVERWORLD, 1, 0, 1));
    assert_eq!(block("minecraft:glass"), block_on_disk(&work, Dimension::OVERWORLD, 2, 0, 2));
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn 書き戻せないチャンクで次元のcloseが失敗したあとも編集して閉じ直せる() {
    let work = make_world("dimension-retry", &[(0, 0)]);
    write_chunk(&work, 40, 0, &chunk_nbt_versioned(40, 0, 1400));

    {
        let mut world = open_writable(&work);
        let dimension = world.dimension("overworld").unwrap().unwrap();
        dimension.set_block(1, 0, 1, "minecraft:dirt").unwrap();
        dimension.chunk_mut(40, 0).unwrap().unwrap().set_is_modified(true);
        assert_eq!(ErrorCode::UnsupportedDataVersion, code_of(dimension.close()));

        // 地形のフォルダは閉じ終わっているが、次の書き込みで開き直す
        dimension.set_block(2, 0, 2, "minecraft:glass").unwrap();
        dimension.chunk_mut(40, 0).unwrap().unwrap().set_is_modified(false);
        dimension.close().unwrap();
    }

    assert_eq!(block("minecraft:dirt"), block_on_disk(&work, Dimension::OVERWORLD, 1, 0, 1));
    assert_eq!(block("minecraft:glass"), block_on_disk(&work, Dimension::OVERWORLD, 2, 0, 2));
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn ワールドのcloseは1つの次元で失敗しても残りの次元を閉じる() {
    // 次元を閉じる順は決まっていないので、書ける次元を多く用意する
    let others = [
        "minecraft:the_nether",
        "minecraft:the_end",
        "test:a",
        "test:b",
        "test:c",
        "test:d",
        "test:e",
    ];
    let work = make_world("world-close", &[(0, 0)]);
    let broken = region_path(&work, 0, 0);

    // ほかの次元にも同じ位置のチャンクを置く
    for id in others {
        write_dimension_chunk(&work, id, 0, 0);
    }

    {
        let mut world = open_writable(&work);

        // すべての次元を書き換える
        for id in others.iter().copied().chain([Dimension::OVERWORLD]) {
            let dimension = world.dimension(id).unwrap().unwrap();
            dimension.set_block(1, 0, 1, "minecraft:dirt").unwrap();
        }

        block_region(&broken);
        assert_eq!(ErrorCode::Io, code_of(world.close()));

        // 書ける次元の変更は、すべて書かれている
        for id in others {
            assert_eq!(block("minecraft:dirt"), block_on_disk(&work, id, 1, 0, 1), "{id}");
        }

        // ワールドは閉じた扱いになっていない
        assert_eq!(others.len() + 1, world.dimension_ids().unwrap().len());

        unblock_region(&broken);
        world.close().unwrap();
        assert_eq!(ErrorCode::InvalidArgument, code_of(world.dimension_ids()));
    }

    assert_eq!(block("minecraft:dirt"), block_on_disk(&work, Dimension::OVERWORLD, 1, 0, 1));
    std::fs::remove_dir_all(&work).unwrap();
}

// ------------------------------------------------------------------
// save_levelの置き換え
// ------------------------------------------------------------------

/// `LevelName`で内容を見分けられるlevel.datを書く
fn write_named_level(directory: &Path, name: &str) {
    write_level(directory, 5023, |data| data.set_string("LevelName", name));
}

fn level_name_of(path: &Path) -> String {
    let named = read_file(path, &NbtReadOptions::default()).unwrap();
    named.tag.get_compound("Data").unwrap().get_string("LevelName").unwrap().to_string()
}

/// `opened`を読んで開いたワールドと、そのあと`disk`に書き換わったlevel.datを用意する
/// 保存すると、level.datは`opened`、level.dat_oldは`disk`になる
fn make_named_world(name: &str) -> (PathBuf, MinecraftWorld) {
    let work = make_world(name, &[]);
    write_named_level(&work, "opened");
    let world = open_writable(&work);
    write_named_level(&work, "disk");
    (work, world)
}

/// フォルダの直下にある、`.tmp`で終わる名前
fn temporary_files(directory: &Path) -> Vec<String> {
    let mut found = Vec::new();

    // 直下の名前を調べる
    for entry in std::fs::read_dir(directory).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();

        // 一時ファイルの名前は.tmpで終わる
        if name.ends_with(".tmp") {
            found.push(name);
        }
    }

    found.sort();
    found
}

fn set_read_only(path: &Path) {
    let mut permissions = std::fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(path, permissions).unwrap();
}

#[test]
fn save_levelは前の内容をlevel_dat_oldに残す() {
    let (work, mut world) = make_named_world("level-backup");

    world.save_level().unwrap();

    assert_eq!("opened", level_name_of(&work.join("level.dat")));
    assert_eq!("disk", level_name_of(&work.join("level.dat_old")));
    assert!(temporary_files(&work).is_empty());
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn save_levelは書き込み禁止のファイルでも何度でも保存できる() {
    let (work, mut world) = make_named_world("level-read-only");
    let level = work.join("level.dat");
    let backup = work.join("level.dat_old");
    let writable = std::fs::metadata(&level).unwrap().permissions();
    set_read_only(&level);

    world.save_level().unwrap();
    assert_eq!("opened", level_name_of(&level));
    assert_eq!("disk", level_name_of(&backup));

    // 2つとも書き込み禁止にして、続けて2回保存する
    set_read_only(&level);
    set_read_only(&backup);
    world.save_level().unwrap();
    world.save_level().unwrap();

    assert_eq!("opened", level_name_of(&level));
    assert_eq!("opened", level_name_of(&backup));
    assert!(temporary_files(&work).is_empty());

    // Windowsは読み取り専用のファイルを消せないので、戻してから片付ける
    std::fs::set_permissions(&level, writable.clone()).unwrap();
    std::fs::set_permissions(&backup, writable).unwrap();
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn save_levelは置き換え先が空のフォルダでもioになり何も変えない() {
    // どちらがフォルダでも、もう一方は変えない
    for (folder, other) in [("level.dat", "level.dat_old"), ("level.dat_old", "level.dat")] {
        let (work, mut world) = make_named_world("level-directory");
        world.save_level().unwrap();
        std::fs::remove_file(work.join(folder)).unwrap();
        std::fs::create_dir(work.join(folder)).unwrap();
        let before = std::fs::read(work.join(other)).unwrap();

        assert_eq!(ErrorCode::Io, code_of(world.save_level()), "{folder}");

        assert!(work.join(folder).is_dir(), "{folder}");
        assert_eq!(0, std::fs::read_dir(work.join(folder)).unwrap().count(), "{folder}");
        assert_eq!(before, std::fs::read(work.join(other)).unwrap(), "{folder}");
        assert!(temporary_files(&work).is_empty(), "{folder}");
        std::fs::remove_dir_all(&work).unwrap();
    }
}

#[test]
fn save_levelはlevel_datが無くてもlevel_dat_oldがフォルダならioになる() {
    let (work, mut world) = make_named_world("level-backup-directory");
    std::fs::remove_file(work.join("level.dat")).unwrap();
    std::fs::create_dir(work.join("level.dat_old")).unwrap();

    assert_eq!(ErrorCode::Io, code_of(world.save_level()));

    assert!(!work.join("level.dat").exists());
    assert!(work.join("level.dat_old").is_dir());
    assert!(temporary_files(&work).is_empty());
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn save_levelはlevel_dat_tmpという名前のものに触らない() {
    // ファイル、書き込み禁止のファイル、フォルダ
    for kind in 0..3 {
        let (work, mut world) = make_named_world("level-leftover");
        let leftover = work.join("level.dat.tmp");

        // 種類に合わせて、残っていたものを作る
        if kind == 2 {
            std::fs::create_dir(&leftover).unwrap();
        } else {
            std::fs::write(&leftover, b"keep").unwrap();
        }

        let writable = std::fs::metadata(&leftover).unwrap().permissions();

        // 2番目は書き込み禁止のファイルにする
        if kind == 1 {
            set_read_only(&leftover);
        }

        world.save_level().unwrap();

        assert_eq!("opened", level_name_of(&work.join("level.dat")), "{kind}");
        assert_eq!(vec!["level.dat.tmp"], temporary_files(&work), "{kind}");

        // 残っていたものはそのまま残る
        if kind == 2 {
            assert!(leftover.is_dir());
        } else {
            assert_eq!(b"keep".to_vec(), std::fs::read(&leftover).unwrap(), "{kind}");
        }

        std::fs::set_permissions(&leftover, writable).unwrap();
        std::fs::remove_dir_all(&work).unwrap();
    }
}

/// ファイルへのリンクを作る
/// 作れない環境では偽を返す
fn link_file(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link).is_ok();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(target, link).is_ok();
    #[cfg(not(any(unix, windows)))]
    let made = {
        let _ = (target, link);
        false
    };
    made
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).unwrap().file_type().is_symlink()
}

#[test]
fn save_levelはリンクを残してリンク先を置き換える() {
    let (work, mut world) = make_named_world("level-link");
    let real = temp_world("level-link-real");
    std::fs::rename(work.join("level.dat"), real.join("level.dat")).unwrap();
    std::fs::write(real.join("backup"), b"old").unwrap();
    // level.dat_oldは相対パスのリンクにする
    let relative = Path::new("..").join(real.file_name().unwrap()).join("backup");

    let level_linked = link_file(&real.join("level.dat"), &work.join("level.dat"));
    let backup_linked = link_file(&relative, &work.join("level.dat_old"));

    // 2つともリンクを作れた環境でだけ確かめる
    if level_linked && backup_linked {
        world.save_level().unwrap();

        assert!(is_link(&work.join("level.dat")));
        assert!(is_link(&work.join("level.dat_old")));
        assert_eq!("opened", level_name_of(&real.join("level.dat")));
        assert_eq!("disk", level_name_of(&real.join("backup")));
        assert!(temporary_files(&work).is_empty());
        assert!(temporary_files(&real).is_empty());
    }

    std::fs::remove_dir_all(&work).unwrap();
    std::fs::remove_dir_all(&real).unwrap();
}

#[cfg(unix)]
#[test]
fn save_levelは権限を引き継ぐ() {
    use std::os::unix::fs::PermissionsExt;

    let mode_of = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let (work, mut world) = make_named_world("level-mode");
    let level = work.join("level.dat");
    let backup = work.join("level.dat_old");
    set_mode(&level, 0o600);

    // 新しく作るlevel.dat_oldは、写し元のlevel.datの権限にする
    world.save_level().unwrap();
    assert_eq!(0o600, mode_of(&level));
    assert_eq!(0o600, mode_of(&backup));

    // 両方あれば、それぞれの権限のままにする
    set_mode(&level, 0o640);
    set_mode(&backup, 0o604);
    world.save_level().unwrap();
    assert_eq!(0o640, mode_of(&level));
    assert_eq!(0o604, mode_of(&backup));
    std::fs::remove_dir_all(&work).unwrap();
}

// ------------------------------------------------------------------
// 書き出したNBTは元と独立している
// ------------------------------------------------------------------

#[test]
fn to_nbtから作ったコンテナは元と独立している() {
    let mut original = PalettedContainer::filled(text("minecraft:air"), 4096, 4);
    original.set(0, text("minecraft:stone")).unwrap();
    let mut copy = PalettedContainer::from_nbt(&original.to_nbt().unwrap(), 4096, 4, false).unwrap();

    copy.set(7, text("minecraft:stone")).unwrap();
    copy.set(5, text("minecraft:dirt")).unwrap();

    assert_eq!(&text("minecraft:air"), original.get(7).unwrap());
    assert_eq!(&text("minecraft:air"), original.get(5).unwrap());
}

#[test]
fn from_nbtに渡した配列を書き換えてもコンテナは変わらない() {
    let mut source = PalettedContainer::filled(text("minecraft:air"), 4096, 4);
    source.set(0, text("minecraft:stone")).unwrap();
    let mut nbt = source.to_nbt().unwrap();
    let container = PalettedContainer::from_nbt(&nbt, 4096, 4, false).unwrap();

    nbt.set("data", NbtTag::LongArray(vec![0; 256]));

    assert_eq!(&text("minecraft:stone"), container.get(0).unwrap());
}

#[test]
fn チャンクを書き換えても読み込みに使った配列は変わらない() {
    let mut block_states = NbtCompound::new();
    block_states.set("data", NbtTag::LongArray(vec![0; 256]));
    block_states.set("palette", string_list(&["minecraft:stone", "minecraft:dirt"]));
    let mut section = NbtCompound::new();
    section.set_byte("Y", 0);
    section.set("block_states", NbtTag::Compound(block_states));
    let mut nbt = chunk_nbt(0, 0);
    nbt.set("sections", compound_list(vec![section]));
    let source = nbt.clone();
    let mut chunk = load(nbt);

    chunk.set_block(0, 0, 0, "minecraft:dirt").unwrap();

    assert_eq!(Some(block("minecraft:dirt")), chunk.get_block(0, 0, 0).unwrap());
    assert_eq!(&source, chunk.raw());
}

#[test]
fn チャンクとセクションのto_nbtは元と何も共有しない() {
    let mut nbt = chunk_nbt(0, 0);
    nbt.set("block_entities", compound_list(vec![position_entry("minecraft:chest", 1, 2, 3)]));
    let mut chunk = load(nbt);
    chunk.set_block(0, 0, 0, "minecraft:glass").unwrap();

    let mut result = written(&chunk);
    result.set_int("xPos", 99);
    let mut section = chunk.section(0).unwrap().to_nbt().unwrap();
    section.set_byte("Y", 9);

    assert_eq!(0, chunk.x().unwrap());
    assert_eq!(0, chunk.section(0).unwrap().raw().get_byte("Y").unwrap());

    let mut duplicate = load(written(&chunk));
    duplicate.set_block(1, 2, 3, "minecraft:dirt").unwrap();
    assert_eq!(Some(block("minecraft:stone")), chunk.get_block(1, 2, 3).unwrap());
    assert_eq!(1, list_len(&chunk, "block_entities"));
}

// ------------------------------------------------------------------
// level.datと次元
// ------------------------------------------------------------------

#[test]
fn 一つ目の構成でもdata_spawnがあればそこから読む() {
    let work = temp_world("spawn");
    write_level(&work, 4671, |data| {
        let mut spawn = NbtCompound::new();
        spawn.set_int_array("pos", vec![467, 4, -120]);
        spawn.set_string("dimension", "minecraft:the_end");
        data.set("spawn", NbtTag::Compound(spawn));
    });

    let world = open_readonly(&work);
    assert_eq!(vec![467, 4, -120], world.level().spawn_pos().unwrap());
    assert_eq!("minecraft:the_end", world.level().spawn_dimension().unwrap());
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn 次元はregionなどを持つフォルダを下までたどって探す() {
    let work = temp_world("nested");
    write_level(&work, 5023, |_| {});
    let root = work.join("dimensions");

    for folder in [
        "minecraft/overworld/region",
        "mypack/sub/dim/region",
        "mypack/a/region",
        "mypack/a/b/entities",
        "mypack/c/poi",
        "mypack/d/data",
        "mypack/a/region/nested/region",
        "mypack/empty",
    ] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }

    let mut world = open_readonly(&work);
    assert_eq!(
        vec![
            "minecraft:overworld",
            "mypack:a",
            "mypack:a/b",
            "mypack:c",
            "mypack:d",
            "mypack:sub/dim",
        ],
        world.dimension_ids().unwrap()
    );
    let nested = world.dimension("mypack:sub/dim").unwrap().unwrap();
    assert_eq!(root.join("mypack/sub/dim"), nested.directory());

    for missing in ["mypack:sub", "mypack:empty", "mypack:a/region/nested", "minecraft:the_nether"] {
        assert!(world.dimension(missing).unwrap().is_none(), "{missing}");
    }

    std::fs::remove_dir_all(&work).unwrap();
}

#[cfg(unix)]
#[test]
fn 上の階層を指すリンクはたどらない() {
    use std::os::unix::fs::symlink;

    let work = temp_world("link-loop");
    let body = work.join("world");
    let space = body.join("dimensions/mypack");
    std::fs::create_dir_all(space.join("a/region")).unwrap();
    write_level(&body, 5023, |_| {});
    symlink(&space, space.join("a/back")).unwrap();

    // ワールドを開くパスとリンク先の綴りが違っても、同じフォルダとみなす
    let alias = work.join("alias");
    symlink(&body, &alias).unwrap();

    // dimensions/より上を指すリンクもたどらない
    symlink(&body, space.join("world-link")).unwrap();
    symlink(&work, space.join("parent-link")).unwrap();
    symlink(body.join("dimensions"), body.join("dimensions/self")).unwrap();

    // たどると次元に見えるフォルダを、上の階層に置く
    std::fs::create_dir_all(body.join("backup/region")).unwrap();
    std::fs::create_dir_all(work.join("neighbour/region")).unwrap();

    let world = open_readonly(&alias);
    assert_eq!(vec!["mypack:a"], world.dimension_ids().unwrap());
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn player_idsは小文字のdatで終わる通常のファイルだけを返す() {
    let work = temp_world("players");
    write_level(&work, 5023, |_| {});
    let players = work.join("players/data");
    std::fs::create_dir_all(&players).unwrap();
    let mut player = NbtCompound::new();
    player.set_int("Health", 20);
    let named = NamedTag::new("", player);
    write_file(players.join("a.dat"), &named, &NbtWriteOptions::default()).unwrap();
    write_file(players.join("x.DAT"), &named, &NbtWriteOptions::default()).unwrap();
    std::fs::create_dir_all(players.join("dir.dat")).unwrap();

    let world = open_readonly(&work);
    assert_eq!(vec!["a"], world.player_ids().unwrap());
    assert!(world.player("dir").unwrap().is_none());
    std::fs::remove_dir_all(&work).unwrap();
}

#[cfg(unix)]
#[test]
fn リンク先の無いリンクは通常のファイルとみなさない() {
    use std::os::unix::fs::symlink;

    let work = temp_world("dangling");
    write_level(&work, 5023, |_| {});
    let players = work.join("players/data");
    std::fs::create_dir_all(&players).unwrap();
    let data = work.join("data/minecraft");
    std::fs::create_dir_all(&data).unwrap();
    let mut player = NbtCompound::new();
    player.set_int("Health", 20);
    let named = NamedTag::new("", player);
    write_file(players.join("a.dat"), &named, &NbtWriteOptions::default()).unwrap();
    symlink(players.join("a.dat"), players.join("link.dat")).unwrap();
    symlink(players.join("nowhere"), players.join("gone.dat")).unwrap();
    symlink(&players, players.join("folder.dat")).unwrap();
    symlink(data.join("nowhere"), data.join("gone.dat")).unwrap();

    let world = open_readonly(&work);
    assert_eq!(vec!["a", "link"], world.player_ids().unwrap());
    assert_eq!(20, world.player("link").unwrap().unwrap().get_int("Health").unwrap());
    assert!(world.player("gone").unwrap().is_none());
    assert!(world.player("folder").unwrap().is_none());
    assert!(world.data_file("gone").unwrap().is_none());
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn 閉じたワールドの呼び出しはinvalid_argument() {
    let work = make_world("closed", &[(0, 0)]);
    let mut world = open_writable(&work);
    world.close().unwrap();

    let codes = [
        code_of(world.player_ids()),
        code_of(world.player("a")),
        code_of(world.dimension_ids()),
        code_of(world.data_file("weather")),
        code_of(world.dimension("overworld")),
        code_of(world.save_level()),
    ];

    for code in codes {
        assert_eq!(ErrorCode::InvalidArgument, code);
    }

    // 閉じた次元はワールドから取り直せるので、次元だけを閉じて確かめる
    let mut world = open_writable(&work);
    let dimension = world.dimension("overworld").unwrap().unwrap();
    dimension.close().unwrap();
    assert_eq!(ErrorCode::InvalidArgument, code_of(dimension.data_file("raids")));
    assert_eq!(ErrorCode::InvalidArgument, code_of(dimension.chunk(0, 0)));
    std::fs::remove_dir_all(&work).unwrap();
}

// ------------------------------------------------------------------
// ビット幅と寛容な読み方
// ------------------------------------------------------------------

#[test]
fn ビット幅が1から31の外ならinvalid_argument() {
    let mut container = NbtCompound::new();
    container.set("palette", string_list(&["minecraft:air"]));

    let codes = [
        code_of(BitStorage::create(0, 16)),
        code_of(BitStorage::create(32, 16)),
        code_of(BitStorage::from_longs(Vec::new(), 0, 16, false)),
        code_of(BitStorage::from_longs(Vec::new(), 65, 16, false)),
        code_of(BitStorage::from_longs(vec![0; 16], 32, 16, false)),
        code_of(PalettedContainer::from_nbt(&container, 64, 0, false)),
        code_of(PalettedContainer::from_nbt(&container, 64, 32, false)),
        // filledはResultを返さないので、最初のsetでエラーになる
        code_of(PalettedContainer::filled(text("minecraft:air"), 64, 0).set(0, text("minecraft:air"))),
        code_of(PalettedContainer::filled(text("minecraft:air"), 64, 32).set(0, text("minecraft:air"))),
    ];

    for code in codes {
        assert_eq!(ErrorCode::InvalidArgument, code);
    }
}

#[test]
fn 幅31を読み書きできる() {
    let max = i32::MAX as u32;
    let mut storage = BitStorage::create(31, 4).unwrap();
    storage.set(0, max).unwrap();
    storage.set(1, 1).unwrap();
    storage.set(3, max - 1).unwrap();

    let reread = BitStorage::from_longs(storage.to_longs(), 31, 4, false).unwrap();

    let values: Vec<u32> = (0..4).map(|index| reread.get(index).unwrap()).collect();
    assert_eq!(vec![max, 1, 0, max - 1], values);
}

#[test]
fn 寛容モードは長さの合わないdataを本来の幅へ詰め直す() {
    let mut storage = BitStorage::create(5, 4096).unwrap();
    storage.set(7, 1).unwrap();
    let mut nbt = NbtCompound::new();
    nbt.set_long_array("data", storage.to_longs());
    nbt.set("palette", string_list(&["minecraft:air", "minecraft:stone"]));

    let mut container = PalettedContainer::from_nbt(&nbt, 4096, 4, true).unwrap();
    assert_eq!(4, container.bits_per_entry());
    assert_eq!(&text("minecraft:stone"), container.get(7).unwrap());
    container.set(0, text("minecraft:stone")).unwrap();
    let result = container.to_nbt().unwrap();

    assert_eq!(256, result.get_long_array("data").unwrap().len());
    let reread = PalettedContainer::from_nbt(&result, 4096, 4, false).unwrap();
    assert_eq!(&text("minecraft:stone"), reread.get(0).unwrap());
    assert_eq!(&text("minecraft:stone"), reread.get(7).unwrap());
    assert_eq!(&text("minecraft:air"), reread.get(8).unwrap());
}

#[test]
fn 寛容モードは添字がパレットに収まる幅を選ぶ() {
    for (bits, index_one, expected) in [(4, 2, "minecraft:forest"), (3, 1, "minecraft:desert")] {
        let mut storage = BitStorage::create(bits, 64).unwrap();
        storage.set(1, index_one).unwrap();
        let mut nbt = NbtCompound::new();
        nbt.set_long_array("data", storage.to_longs());
        nbt.set(
            "palette",
            string_list(&["minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"]),
        );

        let container = PalettedContainer::from_nbt(&nbt, 64, 1, true).unwrap();

        assert_eq!(2, container.bits_per_entry(), "{bits}");
        assert_eq!(&text("minecraft:plains"), container.get(0).unwrap());
        assert_eq!(&text(expected), container.get(1).unwrap());
    }
}

/// 4つのバイオームをパレットに持ち、`data`を指定したコンテナのNBT
fn four_biomes(data: Vec<i64>) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    nbt.set_long_array("data", data);
    nbt.set(
        "palette",
        string_list(&["minecraft:plains", "minecraft:desert", "minecraft:forest", "minecraft:swamp"]),
    );
    nbt
}

#[test]
fn 寛容モードで幅によって中身が変わればmalformed_data() {
    // ビット4だけが立つと、添字1の値が3bitでは2、4bitでは1になる
    let longs = vec![0x10, 0, 0, 0];

    let container = PalettedContainer::from_nbt(&four_biomes(longs.clone()), 64, 1, true);
    assert_eq!(ErrorCode::MalformedData, code_of(container));

    // BitStorageだけで読むときも、長さに合う3と4で中身が違うので読まない
    let storage = BitStorage::from_longs(longs.clone(), 2, 64, true);
    assert_eq!(ErrorCode::MalformedData, code_of(storage));

    // 長さが指定の幅と合っていれば、その幅で読む
    assert_eq!(1, BitStorage::from_longs(longs, 4, 64, true).unwrap().get(1).unwrap());
}

#[test]
fn 寛容モードは幅が違っても中身が同じなら読む() {
    // 最下位のビットは、3bitでも4bitでも添字0の値になる
    for (first, expected) in [(0, "minecraft:plains"), (1, "minecraft:desert")] {
        let longs = vec![first, 0, 0, 0];

        let container =
            PalettedContainer::from_nbt(&four_biomes(longs.clone()), 64, 1, true).unwrap();
        assert_eq!(2, container.bits_per_entry(), "{first}");
        assert_eq!(&text(expected), container.get(0).unwrap());
        assert_eq!(&text("minecraft:plains"), container.get(1).unwrap());

        // BitStorageは長さに合う幅のうち小さいほうで読む
        let storage = BitStorage::from_longs(longs, 2, 64, true).unwrap();
        assert_eq!(3, storage.bits_per_entry(), "{first}");
        assert_eq!(first as u32, storage.get(0).unwrap());
        assert_eq!(0, storage.get(1).unwrap());
    }
}

#[test]
fn 寛容モードで長さに合う幅が無ければmalformed_data() {
    // 64要素が5 longになる幅は無い
    let storage = BitStorage::from_longs(vec![0; 5], 4, 64, true);
    assert_eq!(ErrorCode::MalformedData, code_of(storage));

    let container = PalettedContainer::from_nbt(&four_biomes(vec![0; 5]), 64, 1, true);
    assert_eq!(ErrorCode::MalformedData, code_of(container));
}

#[test]
fn パレットの要素はタグの等値で比べる() {
    let mut first = NbtList::with_element_type(TagType::Int);
    first.push(NbtTag::Int(1)).unwrap();
    let mut second = NbtList::with_element_type(TagType::Int);
    second.push(NbtTag::Int(2)).unwrap();
    let mut left = NbtCompound::new();
    left.set_int_array("k", vec![1]);
    let mut right = NbtCompound::new();
    right.set_int_array("k", vec![2]);
    let pairs = [
        (NbtTag::List(first), NbtTag::List(second)),
        (NbtTag::Float(0.0), NbtTag::Float(-0.0)),
        (NbtTag::Compound(left), NbtTag::Compound(right)),
    ];

    for (before, after) in pairs {
        let mut container = PalettedContainer::filled(before.clone(), 64, 1);
        container.set(0, after.clone()).unwrap();

        assert_eq!(2, container.palette().len());
        assert_eq!(&after, container.get(0).unwrap());
        assert_eq!(&before, container.get(1).unwrap());
    }
}

// ------------------------------------------------------------------
// 座標の限界
// ------------------------------------------------------------------

#[test]
fn 長さと体積は32bitを超える() {
    let box_ = Cuboid::of(i32::MIN, 0, 0, i32::MAX, 0, 0);

    assert_eq!(4294967296_i64, box_.size_x());
    assert_eq!(4294967296_i64, box_.volume().unwrap());
}

#[test]
fn 体積が64bitに収まらなければinvalid_argument() {
    let square = Cuboid::of(0, 0, 0, i32::MAX, i32::MAX, 0);
    let too_large = Cuboid::of(0, i32::MIN, 0, i32::MAX, i32::MAX, 0);
    let whole = Cuboid::of(i32::MIN, i32::MIN, i32::MIN, i32::MAX, i32::MAX, i32::MAX);

    assert_eq!(4611686018427387904_i64, square.volume().unwrap());
    assert_eq!(ErrorCode::InvalidArgument, code_of(too_large.volume()));
    assert_eq!(ErrorCode::InvalidArgument, code_of(whole.volume()));
}

#[test]
fn positionsは座標の上限で終わる() {
    let box_ = Cuboid::of(i32::MAX - 1, i32::MAX, i32::MAX, i32::MAX, i32::MAX, i32::MAX);

    // 終わらない場合に備えて打ち切る
    let found: Vec<i32> = box_.positions().take(5).map(|position| position.x).collect();

    assert_eq!(vec![i32::MAX - 1, i32::MAX], found);
}

// ------------------------------------------------------------------
// 次元の列挙と、IDで開くときの判定
// ------------------------------------------------------------------

/// フォルダへのリンクを作る
/// 作れない環境では偽を返す
fn link_directory(target: &Path, link: &Path) -> bool {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link).is_ok();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(target, link).is_ok();
    #[cfg(not(any(unix, windows)))]
    let made = {
        let _ = (target, link);
        false
    };
    made
}

/// 上の階層を指すリンクと、ほかの場所を指すリンクを持つワールドを作る
/// 戻り値は片付けるフォルダとワールド
/// リンクを作れない環境では`None`
fn make_linked_world(name: &str) -> Option<(PathBuf, PathBuf)> {
    let base = temp_world(name);
    let world = base.join("world");
    let spaces = world.join("dimensions");
    let space = spaces.join("mod");
    std::fs::create_dir_all(spaces.join("minecraft/overworld/region")).unwrap();
    std::fs::create_dir_all(space.join("real/region")).unwrap();
    std::fs::create_dir_all(base.join("outside/region")).unwrap();
    write_level(&world, 5023, |_| {});

    let links = [
        (world.clone(), spaces.join("up")),
        (base.clone(), spaces.join("above")),
        (space.clone(), space.join("real/back")),
        (space.clone(), space.join("self")),
        (space.join("real"), space.join("alias")),
        (base.join("outside"), space.join("outside")),
    ];

    // リンクを順に作る
    for (target, link) in links {
        // 1つでも作れなければ確かめられない
        if !link_directory(&target, &link) {
            std::fs::remove_dir_all(&base).unwrap();
            return None;
        }
    }

    Some((base, world))
}

#[test]
fn dimension_idsが返すidはすべて開ける() {
    // リンクを作れない環境では確かめない
    let Some((base, work)) = make_linked_world("linked-listed") else {
        return;
    };

    {
        let mut world = open_readonly(&work);
        let ids = world.dimension_ids().unwrap();
        assert_eq!(vec!["minecraft:overworld", "mod:alias", "mod:outside", "mod:real"], ids);

        // 列挙した順に開く
        for id in ids {
            assert!(world.dimension(&id).unwrap().is_some(), "{id}");
        }
    }

    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn 上の階層を指すリンクを通るidは無いものとする() {
    // リンクを作れない環境では確かめない
    let Some((base, work)) = make_linked_world("linked-up") else {
        return;
    };

    {
        let mut world = open_readonly(&work);
        let ids = [
            "up:dimensions/minecraft/overworld",
            "above:world/dimensions/minecraft/overworld",
            "mod:self/real",
            "mod:real/back/real",
            "mod:alias/back/real",
        ];

        // どのIDも上の階層を指すリンクを途中で通る
        for id in ids {
            assert!(world.dimension(id).unwrap().is_none(), "{id}");
        }
    }

    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn dimension_idsに無い書き方のidは開けない() {
    // リンクを作れない環境では確かめない
    let Some((base, work)) = make_linked_world("linked-spelling") else {
        return;
    };

    {
        let mut world = open_readonly(&work);
        // 大文字小文字を区別しないファイルシステムでも、一覧にある書き方だけを認める
        let ids =
            ["Minecraft:overworld", "minecraft:Overworld", "mod:REAL", "mod:real/", "mod:/real"];

        // どのIDも、フォルダの名前と書き方が違う
        for id in ids {
            assert!(world.dimension(id).unwrap().is_none(), "{id}");
        }
    }

    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn 名前にコロンを含む名前空間のフォルダは数えない() {
    let work = temp_world("colon-namespace");
    write_level(&work, 5023, |_| {});

    // Windowsなど、コロンを含む名前を作れない環境では確かめない
    if std::fs::create_dir_all(work.join("dimensions").join("a:b").join("c/region")).is_ok() {
        let world = open_readonly(&work);
        assert!(world.dimension_ids().unwrap().is_empty());
    }

    std::fs::remove_dir_all(&work).unwrap();
}

// ------------------------------------------------------------------
// 権限が無くて調べられないフォルダ
// ------------------------------------------------------------------

/// 次元、データファイル、プレイヤーを持つ26.3のワールドを作る
#[cfg(unix)]
fn make_data_world(name: &str) -> PathBuf {
    let work = make_world(name, &[(0, 0)]);
    let named = NamedTag::new("", chunk_nbt(0, 0));

    // 付随データとプレイヤーのファイルを置く
    for file in
        ["data/minecraft/a.dat", "players/data/u.dat", "dimensions/minecraft/overworld/data/minecraft/b.dat"]
    {
        let path = work.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_file(&path, &named, &NbtWriteOptions::default()).unwrap();
    }

    work
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// フォルダの権限を変える
/// 管理者など、権限による制限が効かない環境では元に戻して偽を返す
#[cfg(unix)]
fn deny(path: &Path, mode: u32) -> bool {
    set_mode(path, mode);

    // 無いファイルを調べて、権限の制限が効くかを見る
    match std::fs::metadata(path.join("missing")) {
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => true,
        _ => {
            set_mode(path, 0o755);
            false
        }
    }
}

#[cfg(unix)]
#[test]
fn 調べられないフォルダは無いものとせずioになる() {
    type Action = fn(&mut MinecraftWorld) -> Result<()>;
    let dimension: Action = |world| world.dimension("minecraft:overworld").map(drop);
    let ids: Action = |world| world.dimension_ids().map(drop);
    let data: Action = |world| world.data_file("a").map(drop);
    let player_ids: Action = |world| world.player_ids().map(drop);
    let player: Action = |world| world.player("u").map(drop);
    let cases: [(&str, u32, Action); 12] = [
        ("dimensions/minecraft", 0o000, dimension),
        ("dimensions/minecraft", 0o000, ids),
        ("dimensions/minecraft/overworld", 0o000, dimension),
        ("dimensions/minecraft/overworld", 0o000, ids),
        ("dimensions", 0o000, dimension),
        ("data", 0o000, data),
        ("data/minecraft", 0o000, data),
        ("players", 0o000, player_ids),
        ("players", 0o000, player),
        ("players/data", 0o000, player_ids),
        ("players/data", 0o000, player),
        // 一覧は読めても、中のファイルを調べられない
        ("players/data", 0o444, player_ids),
    ];
    let work = make_data_world("no-permission");

    // 権限を1か所ずつ外して確かめる
    for (folder, mode, action) in cases {
        let mut world = open_readonly(&work);
        let path = work.join(folder);

        // 権限の制限が効かない環境では確かめない
        if !deny(&path, mode) {
            break;
        }

        let result = action(&mut world);
        set_mode(&path, 0o755);
        assert_eq!(ErrorCode::Io, code_of(result), "{folder} {mode:o}");
    }

    std::fs::remove_dir_all(&work).unwrap();
}

#[cfg(unix)]
#[test]
fn 調べられない次元の中のフォルダはioになる() {
    type Action = fn(&mut Dimension) -> Result<()>;
    let actions: [(&str, Action); 6] = [
        ("region_folder", |dimension| dimension.region_folder().map(drop)),
        ("entity_folder", |dimension| dimension.entity_folder().map(drop)),
        ("poi_folder", |dimension| dimension.poi_folder().map(drop)),
        ("chunk", |dimension| dimension.chunk(0, 0).map(drop)),
        ("chunk_positions", |dimension| dimension.chunk_positions().map(drop)),
        ("data_file", |dimension| dimension.data_file("b").map(drop)),
    ];
    let work = make_data_world("no-permission-dimension");
    let folder = work.join("dimensions/minecraft/overworld");

    // 次元を開いたあとで権限を外す
    for (name, action) in actions {
        let mut world = open_readonly(&work);
        let dimension = world.dimension("minecraft:overworld").unwrap().unwrap();

        // 権限の制限が効かない環境では確かめない
        if !deny(&folder, 0o000) {
            break;
        }

        let result = action(dimension);
        set_mode(&folder, 0o755);
        assert_eq!(ErrorCode::Io, code_of(result), "{name}");
    }

    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn 無いファイルや途中がファイルのパスは無いものとする() {
    let work = make_world("missing-things", &[(0, 0)]);
    std::fs::write(work.join("dimensions/plain"), b"x").unwrap();
    std::fs::write(work.join("data"), b"x").unwrap();

    {
        let mut world = open_readonly(&work);
        assert!(world.dimension("plain:a").unwrap().is_none());
        assert!(world.data_file("a").unwrap().is_none());
        assert!(world.player("nobody").unwrap().is_none());
        assert!(world.player_ids().unwrap().is_empty());
        assert_eq!(vec!["minecraft:overworld"], world.dimension_ids().unwrap());
    }

    std::fs::remove_dir_all(&work).unwrap();
}

// ------------------------------------------------------------------
// 通常のファイルでないlevel.dat
// ------------------------------------------------------------------

/// 別のスレッドでワールドを開き、戻ってきたエラーの分類を返す
/// FIFOを開いて止まった場合は、待ちきれずに失敗する
fn open_code_without_blocking(directory: &Path) -> ErrorCode {
    let directory = directory.to_path_buf();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = MinecraftWorld::open(&directory, WorldOpenOptions::default());
        // 待つのをやめた後なら、送れなくてもよい
        let _ = sender.send(code_of(result));
    });
    receiver.recv_timeout(std::time::Duration::from_secs(10)).expect("openが戻らない")
}

#[test]
fn level_datがフォルダならioになる() {
    let work = temp_world("open-level-directory");
    std::fs::create_dir(work.join("level.dat")).unwrap();

    assert_eq!(ErrorCode::Io, open_code_without_blocking(&work));
    std::fs::remove_dir_all(&work).unwrap();
}

#[cfg(unix)]
#[test]
fn level_datがfifoやデバイスやソケットなら止まらずにioになる() {
    let work = temp_world("level-special");
    let level = work.join("level.dat");
    let fifo = work.join("fifo");

    // FIFOそのものと、FIFOを指すリンク
    if std::process::Command::new("mkfifo").arg(&fifo).status().is_ok_and(|status| status.success()) {
        std::os::unix::fs::symlink(&fifo, &level).unwrap();
        assert_eq!(ErrorCode::Io, open_code_without_blocking(&work), "FIFOへのリンク");
        std::fs::remove_file(&level).unwrap();
        std::fs::rename(&fifo, &level).unwrap();
        assert_eq!(ErrorCode::Io, open_code_without_blocking(&work), "FIFO");
        std::fs::remove_file(&level).unwrap();
    }

    // 読むと空になるデバイス
    std::os::unix::fs::symlink("/dev/null", &level).unwrap();
    assert_eq!(ErrorCode::Io, open_code_without_blocking(&work), "デバイス");
    std::fs::remove_file(&level).unwrap();

    // ソケットのパスは長さに限りがあるので、作れない環境では確かめない
    if let Ok(_socket) = std::os::unix::net::UnixListener::bind(&level) {
        assert_eq!(ErrorCode::Io, open_code_without_blocking(&work), "ソケット");
    }

    std::fs::remove_dir_all(&work).unwrap();
}

#[cfg(unix)]
#[test]
fn 開いたあとでlevel_datがfifoになってもsave_levelは止まらない() {
    let work = make_world("level-fifo-after-open", &[]);
    let level = work.join("level.dat");
    let (sender, receiver) = std::sync::mpsc::channel();
    let directory = work.clone();
    std::thread::spawn(move || {
        let mut world = open_writable(&directory);
        let level = directory.join("level.dat");
        std::fs::remove_file(&level).unwrap();

        // mkfifoの無い環境では確かめない
        if std::process::Command::new("mkfifo").arg(&level).status().is_ok_and(|status| status.success()) {
            world.save_level().unwrap();
        }

        let _ = sender.send(());
    });

    receiver.recv_timeout(std::time::Duration::from_secs(10)).expect("save_levelが戻らない");

    // FIFOは読まずに、新しいlevel.datへ置き換える
    if level.exists() {
        assert!(level.is_file());
    }

    std::fs::remove_dir_all(&work).unwrap();
}

// ------------------------------------------------------------------
// フォルダ名にならない次元ID
// ------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn 空や点の部分を含む次元idはフォルダを調べずに無いものとする() {
    let work = make_world("odd-dimension-ids", &[(0, 0)]);
    let dimensions = work.join("dimensions");
    let mut world = open_readonly(&work);

    // 権限の制限が効かない環境では確かめられない
    if !deny(&dimensions, 0o000) {
        return;
    }

    let ids = [
        "ns:..", "ns:.", "ns:", "ns:real/", "ns:/real", "ns:a//b", "ns:a/../b", ":real", "..:real",
        ".:real", "a/b:real", "",
    ];
    let found: Vec<(&str, std::result::Result<bool, ErrorCode>)> = ids
        .iter()
        .map(|id| (*id, world.dimension(id).map(|found| found.is_some()).map_err(|error| error.code())))
        .collect();
    // フォルダ名になるIDは、調べられないのでIOになる
    let normal = world.dimension("ns:real").map(|found| found.is_some()).map_err(|error| error.code());
    set_mode(&dimensions, 0o755);

    // 権限を戻してから、まとめて確かめる
    for (id, result) in found {
        assert_eq!(Ok(false), result, "{id}");
    }

    assert_eq!(Err(ErrorCode::Io), normal);
    std::fs::remove_dir_all(&work).unwrap();
}

// ------------------------------------------------------------------
// NBTに書けない長さの名前
// ------------------------------------------------------------------

/// `minecraft:`を付けると、MUTF-8で`length`バイトになるブロック名
fn block_name_of_length(length: usize) -> String {
    format!("minecraft:{}", "a".repeat(length - "minecraft:".len()))
}

/// `minecraft:stone`にプロパティを1つ付けた状態
fn stone_with(key: &str, value: &str) -> BlockState {
    BlockState::of("minecraft:stone").with(key, value)
}

/// ブロック名、プロパティの名前、値のどれかが、MUTF-8で65535バイトを超える状態
fn states_with_too_long_text() -> Vec<BlockState> {
    let too_long = "a".repeat(65536);
    // UTF-8では短くても、MUTF-8で65535バイトを超える名前
    // 3バイトの文字と、MUTF-8では6バイトになる補助文字
    let wide = format!("minecraft:{}", "あ".repeat(21842));
    let supplementary = format!("minecraft:{}", "\u{1F600}".repeat(10921));
    vec![
        BlockState::of(block_name_of_length(65536)),
        BlockState::of(wide),
        BlockState::of(supplementary),
        stone_with(&too_long, "x"),
        stone_with("x", &too_long),
        // NULはUTF-8では1バイトだが、MUTF-8では2バイトになる
        stone_with("x", &"\0".repeat(32768)),
    ]
}

#[test]
fn 長すぎる名前はto_nbt_for_data_versionがinvalid_argumentにする() {
    let states = states_with_too_long_text();
    let name = block_name_of_length(65535);
    let longest = BlockState::of(name.as_str()).with("k".repeat(65535), "v".repeat(65535));

    // Name / Propertiesの形式と、id / propertiesの形式の境目をまたいで確かめる
    for data_version in [1519, 5005, 5006, TARGET_DATA_VERSION] {
        // 名前、プロパティ名、値のどれが長くても断る
        for state in &states {
            let code = code_of(state.to_nbt_for_data_version(data_version));
            assert_eq!(ErrorCode::InvalidArgument, code, "{data_version}");
        }

        // ちょうど65535バイトなら変換できる
        longest.to_nbt_for_data_version(data_version).unwrap();
        BlockState::of(name.as_str()).to_nbt_for_data_version(data_version).unwrap();
    }
}

#[test]
fn 長すぎる名前はset_blockとset_biomeがその場でinvalid_argumentにする() {
    let mut chunk = load(chunk_nbt(0, 0));
    let before = written(&chunk);
    let too_long = "a".repeat(65536);
    let states = states_with_too_long_text();

    // 名前、プロパティ名、値のどれが長くても断る
    for state in &states {
        assert_eq!(ErrorCode::InvalidArgument, code_of(chunk.set_block(0, 0, 0, state)));
    }

    let text = block_name_of_length(65536);
    assert_eq!(ErrorCode::InvalidArgument, code_of(chunk.set_block(0, 0, 0, text.as_str())));
    assert_eq!(ErrorCode::InvalidArgument, code_of(chunk.set_biome(0, 0, 0, &too_long)));
    assert!(!chunk.is_modified());
    assert_eq!(before, written(&chunk));

    // ちょうど65535バイトなら置けて、書き出せる
    let limit = block_name_of_length(65535);
    chunk.set_block(0, 0, 0, &stone_with(&"k".repeat(65535), &"v".repeat(65535))).unwrap();
    chunk.set_block(1, 0, 0, limit.as_str()).unwrap();
    chunk.set_biome(0, 0, 0, &limit).unwrap();
    write_bytes(&NamedTag::new("", written(&chunk)), &NbtWriteOptions::default()).unwrap();
}

#[test]
fn 長すぎる名前を断ったあともflushできる() {
    let work = make_world("long-names-flush", &[(0, 0)]);
    let mut world = open_writable(&work);
    let dimension = world.dimension("overworld").unwrap().unwrap();
    let name = block_name_of_length(70000);

    assert_eq!(ErrorCode::InvalidArgument, code_of(dimension.set_block(0, 0, 0, name.as_str())));
    assert_eq!(ErrorCode::InvalidArgument, code_of(dimension.set_biome(0, 0, 0, &name)));

    dimension.flush().unwrap();
    world.close().unwrap();
    std::fs::remove_dir_all(&work).unwrap();
}

//! ブロックの絶対座標と、その範囲

use std::fmt;

use crate::anvil::ChunkPos;
use crate::error::{Error, ErrorCode, Result};

/// ブロックの絶対座標
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockPos {
    /// X座標
    pub x: i32,
    /// Y座標
    pub y: i32,
    /// Z座標
    pub z: i32,
}

impl BlockPos {
    /// 座標を指定して作る
    pub fn new(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos { x, y, z }
    }

    /// この座標を含むチャンクの座標
    /// 算術右シフトなので負の座標でも正しく求まる
    pub fn chunk_pos(&self) -> ChunkPos {
        ChunkPos::new(self.x >> 4, self.z >> 4)
    }

    /// チャンク内でのX位置 (0..15)
    pub fn local_x(&self) -> i32 {
        self.x & 15
    }

    /// チャンク内でのZ位置 (0..15)
    pub fn local_z(&self) -> i32 {
        self.z & 15
    }

    /// 各軸へずらした座標を返す
    ///
    /// ずらした先がi32に収まらなければ[`ErrorCode::InvalidArgument`]
    pub fn offset(&self, dx: i32, dy: i32, dz: i32) -> Result<BlockPos> {
        // 3軸とも収まる場合だけ、新しい座標を返す
        match (self.x.checked_add(dx), self.y.checked_add(dy), self.z.checked_add(dz)) {
            (Some(x), Some(y), Some(z)) => Ok(BlockPos::new(x, y, z)),
            _ => Err(Error::new(
                ErrorCode::InvalidArgument,
                format!("ずらした座標がi32に収まらない: {self} + ({dx}, {dy}, {dz})"),
            )),
        }
    }
}

impl fmt::Display for BlockPos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "({}, {}, {})", self.x, self.y, self.z)
    }
}

/// ブロック座標の直方体の範囲
///
/// 両端を含む
/// `Cuboid::of(0, 0, 0, 0, 0, 0)`は1ブロック
///
/// 範囲内のブロックを順に処理したいときに使う
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cuboid {
    /// Xの最小値
    pub min_x: i32,
    /// Yの最小値
    pub min_y: i32,
    /// Zの最小値
    pub min_z: i32,
    /// Xの最大値（含む）
    pub max_x: i32,
    /// Yの最大値（含む）
    pub max_y: i32,
    /// Zの最大値（含む）
    pub max_z: i32,
}

impl Cuboid {
    /// 両端の座標から作る
    /// 大小の順序は問わない
    /// 内部で小さいほうを最小に揃える
    pub fn new(first: BlockPos, second: BlockPos) -> Cuboid {
        Cuboid {
            min_x: first.x.min(second.x),
            min_y: first.y.min(second.y),
            min_z: first.z.min(second.z),
            max_x: first.x.max(second.x),
            max_y: first.y.max(second.y),
            max_z: first.z.max(second.z),
        }
    }

    /// 両端の座標から作る
    pub fn of(x1: i32, y1: i32, z1: i32, x2: i32, y2: i32, z2: i32) -> Cuboid {
        Cuboid::new(BlockPos::new(x1, y1, z1), BlockPos::new(x2, y2, z2))
    }

    /// X方向の長さ
    pub fn size_x(&self) -> i64 {
        i64::from(self.max_x) - i64::from(self.min_x) + 1
    }

    /// Y方向の長さ
    pub fn size_y(&self) -> i64 {
        i64::from(self.max_y) - i64::from(self.min_y) + 1
    }

    /// Z方向の長さ
    pub fn size_z(&self) -> i64 {
        i64::from(self.max_z) - i64::from(self.min_z) + 1
    }

    /// 含まれるブロックの個数
    ///
    /// 個数が64bit整数に収まらなければ[`ErrorCode::InvalidArgument`]を返す
    pub fn volume(&self) -> Result<i64> {
        self.size_x()
            .checked_mul(self.size_y())
            .and_then(|area| area.checked_mul(self.size_z()))
            .ok_or_else(|| {
                Error::new(ErrorCode::InvalidArgument, format!("体積が64bit整数に収まらない: {self}"))
            })
    }

    /// その座標が範囲に含まれるか
    pub fn contains(&self, x: i32, y: i32, z: i32) -> bool {
        x >= self.min_x
            && x <= self.max_x
            && y >= self.min_y
            && y <= self.max_y
            && z >= self.min_z
            && z <= self.max_z
    }

    /// 範囲内の座標を順に返す
    /// 並びはY、Z、Xの順で、Xがいちばん内側で動く
    pub fn positions(&self) -> impl Iterator<Item = BlockPos> + '_ {
        // Xがいちばん内側で動くので、同じチャンクの並びを続けて扱える
        (self.min_y..=self.max_y).flat_map(move |y| {
            (self.min_z..=self.max_z)
                .flat_map(move |z| (self.min_x..=self.max_x).map(move |x| BlockPos::new(x, y, z)))
        })
    }
}

impl fmt::Display for Cuboid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "({}, {}, {})-({}, {}, {})",
            self.min_x, self.min_y, self.min_z, self.max_x, self.max_y, self.max_z
        )
    }
}

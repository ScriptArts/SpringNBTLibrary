using System.Buffers.Binary;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Runtime.Intrinsics;
using ArmCrc32 = System.Runtime.Intrinsics.Arm.Crc32;

namespace SpringNBTLibrary.Nbt;

/// <summary>
/// gzipのCRC32とzlibのAdler-32
/// .NETの標準には無いので、外部のパッケージを増やさずに自前で計算する
/// </summary>
internal static class Checksums
{
    /// <summary>Adler-32の法</summary>
    private const uint AdlerModulus = 65521;

    /// <summary>剰余を取らずに足し込めるバイト数（16の倍数）</summary>
    private const int AdlerBlock = 5536;

    /// <summary>CRC32を8バイトずつ計算するための表</summary>
    private static readonly uint[][] CrcTables = CreateCrcTables();

    /// <summary>CRC32（多項式0xEDB88320）</summary>
    internal static uint Crc32(ReadOnlySpan<byte> data)
    {
        uint crc = 0xFFFFFFFF;

        // ARM64には同じ多項式の命令があるので、使える場合は8バイトずつ命令で進める
        if (ArmCrc32.Arm64.IsSupported)
        {
            ref byte start = ref MemoryMarshal.GetReference(data);
            int index = 0;

            // 8バイト単位で進め、残りは下の表の計算に回す
            for (; index + 8 <= data.Length; index += 8)
            {
                crc = ArmCrc32.Arm64.ComputeCrc32(crc, Unsafe.ReadUnaligned<ulong>(ref Unsafe.Add(ref start, index)));
            }

            data = data[index..];
        }

        // 8バイトずつ、位置ごとの表を引いてまとめる
        while (data.Length >= 8)
        {
            uint low = crc ^ BinaryPrimitives.ReadUInt32LittleEndian(data);
            uint high = BinaryPrimitives.ReadUInt32LittleEndian(data[4..]);
            crc = CrcTables[7][low & 0xFF] ^ CrcTables[6][(low >> 8) & 0xFF]
                ^ CrcTables[5][(low >> 16) & 0xFF] ^ CrcTables[4][low >> 24]
                ^ CrcTables[3][high & 0xFF] ^ CrcTables[2][(high >> 8) & 0xFF]
                ^ CrcTables[1][(high >> 16) & 0xFF] ^ CrcTables[0][high >> 24];
            data = data[8..];
        }

        // 残りは1バイトずつ
        foreach (byte value in data)
        {
            crc = CrcTables[0][(crc ^ value) & 0xFF] ^ (crc >> 8);
        }

        return ~crc;
    }

    /// <summary>Adler-32</summary>
    internal static uint Adler32(ReadOnlySpan<byte> data)
    {
        uint first = 1;
        uint second = 0;

        // 32bitで桁あふれしない大きさに区切り、区切りごとに剰余を取る
        while (data.Length > 0)
        {
            ReadOnlySpan<byte> block = data[..Math.Min(AdlerBlock, data.Length)];
            data = data[block.Length..];
            int index = 0;

            // ベクトル命令が使えれば、16バイトずつまとめて足し込む
            if (Vector128.IsHardwareAccelerated && block.Length >= 16)
            {
                index = AddVectorized(block, ref first, ref second);
            }

            // 16バイトに満たない残りは1バイトずつ
            for (; index < block.Length; index++)
            {
                first += block[index];
                second += first;
            }

            first %= AdlerModulus;
            second %= AdlerModulus;
        }

        return (second << 16) | first;
    }

    /// <summary>16バイトずつ足し込み、処理したバイト数を返す</summary>
    private static int AddVectorized(ReadOnlySpan<byte> block, ref uint first, ref uint second)
    {
        // 16バイトのまとまりの中のi番目は、2つ目の和に(16 - i)回足される
        Vector128<ushort> lowWeights = Vector128.Create((ushort)16, 15, 14, 13, 12, 11, 10, 9);
        Vector128<ushort> highWeights = Vector128.Create((ushort)8, 7, 6, 5, 4, 3, 2, 1);
        Vector128<uint> sums = Vector128<uint>.Zero;
        Vector128<uint> earlierSums = Vector128<uint>.Zero;
        Vector128<uint> weightedSums = Vector128<uint>.Zero;
        ref byte start = ref MemoryMarshal.GetReference(block);
        int index = 0;

        // 16バイトのまとまりごとに、和と重み付きの和を足し込む
        for (; index + 16 <= block.Length; index += 16)
        {
            Vector128<byte> bytes = Vector128.LoadUnsafe(ref start, (nuint)index);
            (Vector128<ushort> low, Vector128<ushort> high) = Vector128.Widen(bytes);
            earlierSums += sums;
            (Vector128<uint> lowSum, Vector128<uint> highSum) = Vector128.Widen(low + high);
            sums += lowSum + highSum;
            (Vector128<uint> lowWeighted, Vector128<uint> highWeighted) =
                Vector128.Widen((low * lowWeights) + (high * highWeights));
            weightedSums += lowWeighted + highWeighted;
        }

        // 2つ目の和には、各まとまりより前の1つ目の和の16倍と、重み付きの和を加える
        ulong added = ((ulong)first * (uint)index) + (16UL * Vector128.Sum(earlierSums))
            + Vector128.Sum(weightedSums);
        second = (uint)((second + added) % AdlerModulus);
        first += Vector128.Sum(sums);
        return index;
    }

    private static uint[][] CreateCrcTables()
    {
        uint[][] tables = new uint[8][];
        tables[0] = new uint[256];

        // 1バイトぶんの値ごとに、8回の割り算の結果を覚える
        for (uint index = 0; index < 256; index++)
        {
            uint value = index;

            // 下位のビットから1つずつ割る
            for (int bit = 0; bit < 8; bit++)
            {
                // 最下位ビットが立っていれば、多項式を引く
                if ((value & 1) != 0)
                {
                    value = 0xEDB88320 ^ (value >> 1);
                }
                else
                {
                    value >>= 1;
                }
            }

            tables[0][index] = value;
        }

        // 残りの表は、1つ前の表の値をもう1バイトぶん進めて作る
        for (int table = 1; table < 8; table++)
        {
            tables[table] = new uint[256];

            // 1バイトの値ごとに求める
            for (int index = 0; index < 256; index++)
            {
                uint previous = tables[table - 1][index];
                tables[table][index] = tables[0][previous & 0xFF] ^ (previous >> 8);
            }
        }

        return tables;
    }
}

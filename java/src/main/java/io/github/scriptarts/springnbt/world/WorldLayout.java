package io.github.scriptarts.springnbt.world;

import io.github.scriptarts.springnbt.ErrorCode;
import io.github.scriptarts.springnbt.SpringNbtException;
import io.github.scriptarts.springnbt.nbt.NbtCompound;
import java.io.IOException;
import java.nio.file.AccessDeniedException;
import java.nio.file.DirectoryIteratorException;
import java.nio.file.DirectoryStream;
import java.nio.file.Files;
import java.nio.file.InvalidPathException;
import java.nio.file.Path;
import java.nio.file.attribute.BasicFileAttributes;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;

/**
 * ワールドの構成の世代1つ分
 * ライブラリの内部だけで使う
 *
 * <p>世代ごとの違いはこの表に集める
 * ワールドと{@code level.dat}の読み書きは表の値に従い、DataVersionによる分岐をほかの場所に書かない
 */
final class WorldLayout {

    /** L2（26.1以降）が始まるDataVersion */
    static final int L2_MIN_DATA_VERSION = 4786;

    /**
     * 標準の次元のIDと、L1でのワールド直下からの相対ディレクトリ
     * 並びがL1の{@code dimensionIds}の並びになる
     */
    private static final String[][] L1_STANDARD_DIMENSIONS = {
        {"minecraft:overworld", ""},
        {"minecraft:the_nether", "DIM-1"},
        {"minecraft:the_end", "DIM1"},
    };

    /**
     * 次元のフォルダの中身にあたるフォルダ
     * どれかを直接持つフォルダを次元とする
     */
    private static final List<String> DIMENSION_CONTENTS = List.of("region", "entities", "poi", "data");

    /** L1の{@code Difficulty}の数値に対応する名前 */
    private static final String[] L1_DIFFICULTIES = {"peaceful", "easy", "normal", "hard"};

    /** L1: 1.13〜1.21.x */
    private static final WorldLayout L1 = new WorldLayout(
            true,
            new String[] {"playerdata"},
            new String[] {"data"});

    /** L2: 26.1以降 */
    private static final WorldLayout L2 = new WorldLayout(
            false,
            new String[] {"players", "data"},
            new String[] {"data", "minecraft"});

    private final boolean legacy;
    private final String[] playerFolder;
    private final String[] dataFolder;

    private WorldLayout(boolean legacy, String[] playerFolder, String[] dataFolder) {
        this.legacy = legacy;
        this.playerFolder = playerFolder;
        this.dataFolder = dataFolder;
    }

    /**
     * DataVersionから世代を引く
     * L1より古い値もL1として扱う
     *
     * @param dataVersion DataVersion
     * @return 世代
     */
    static WorldLayout forDataVersion(int dataVersion) {
        // 境界以上ならL2、それ未満はL1
        if (dataVersion >= L2_MIN_DATA_VERSION) {
            return L2;
        }

        return L1;
    }

    /**
     * {@code level.dat}の{@code Data}と、利用者の指定から世代を決める
     *
     * <p>指定があればそれを使い、無ければ{@code Data.DataVersion}で決める
     * {@code DataVersion}が無い古いワールドはL1として扱う
     *
     * @param data      {@code level.dat}の{@code Data}
     * @param requested 利用者の指定
     * 無ければnull
     * @return 世代
     * @throws SpringNbtException 指定が扱える下限より小さい場合
     */
    static WorldLayout detect(NbtCompound data, Integer requested) {
        if (requested != null) {
            // 指定は下限より小さいと解釈のしようがない
            if (requested < ChunkFormat.OLDEST_FORMAT_DATA_VERSION) {
                throw SpringNbtException.invalidArgument(
                        "世代を選ぶDataVersionは" + ChunkFormat.OLDEST_FORMAT_DATA_VERSION
                                + "以上でなければならない: " + requested);
            }

            return forDataVersion(requested);
        }

        Integer found = data.optInt("DataVersion");

        // DataVersionが無いのは1.9より前のワールドなのでL1
        if (found == null) {
            return L1;
        }

        return forDataVersion(found);
    }

    /**
     * 次元のフォルダのパス
     * 次元のIDは名前空間つきで渡す
     *
     * @param worldDirectory ワールドのフォルダ
     * @param dimensionId    次元ID
     * @return パス
     */
    Path dimensionDirectory(Path worldDirectory, String dimensionId) {
        // L1の標準の次元は、ワールド直下かDIM-1/ DIM1/に置かれる
        if (legacy) {
            for (String[] standard : L1_STANDARD_DIMENSIONS) {
                // 標準の次元ならその専用の場所を返す
                if (dimensionId.equals(standard[0])) {
                    // オーバーワールドはワールドのフォルダそのもの
                    if (standard[1].isEmpty()) {
                        return worldDirectory;
                    }

                    return worldDirectory.resolve(standard[1]);
                }
            }
        }

        int colon = dimensionId.indexOf(':');
        return worldDirectory.resolve("dimensions")
                .resolve(dimensionId.substring(0, colon))
                .resolve(dimensionId.substring(colon + 1));
    }

    /**
     * 次元が存在するか
     * {@link #dimensionIds}が返すIDだけを存在するものとする
     *
     * @param worldDirectory ワールドのフォルダ
     * @param dimensionId    次元ID
     * @return 存在すればtrue
     * @throws SpringNbtException 権限が無いなどの理由で調べられない場合（{@code IO}）
     */
    boolean hasDimension(Path worldDirectory, String dimensionId) {
        // L1の標準の次元は、専用の場所で判断する
        if (legacy && isL1Standard(dimensionId)) {
            Path directory = dimensionDirectory(worldDirectory, dimensionId);

            // オーバーワールドはワールド直下なので、region/の有無で判断する
            if (dimensionId.equals(L1_STANDARD_DIMENSIONS[0][0])) {
                return isDirectory(directory.resolve("region"));
            }

            return isDirectory(directory);
        }

        int colon = dimensionId.indexOf(':');
        String namespace = dimensionId.substring(0, colon);

        // 列挙で返さないIDは、存在しないものとする
        if (!isFolderName(namespace) || namespace.contains("/")) {
            return false;
        }

        List<String> names = new ArrayList<>();
        names.add(namespace);

        // 次元のパスの各部分は、そのままフォルダ名になる
        for (String part : dimensionId.substring(colon + 1).split("/", -1)) {
            // 次元の中身のフォルダは、次元のパスにならない
            if (!isFolderName(part) || DIMENSION_CONTENTS.contains(part)) {
                return false;
            }

            names.add(part);
        }

        Path current = worldDirectory.resolve("dimensions");

        // dimensions/が無ければ、追加の次元は無い
        if (!isDirectory(current)) {
            return false;
        }

        List<Path> chain = new ArrayList<>(List.of(realPath(worldDirectory), realPath(current)));

        // dimensionIdsと同じように、dimensions/から1段ずつたどる
        for (String name : names) {
            current = childDirectory(current, name);

            // 綴りまで一致するフォルダが無ければ、次元は無い
            if (current == null) {
                return false;
            }

            Path real = realPath(current);

            // 上の階層を指すリンクは、dimensionIdsもたどらない
            if (leadsUp(real, chain)) {
                return false;
            }

            chain.add(real);
        }

        return holdsDimension(current);
    }

    /**
     * フォルダがあるかを調べる
     * 権限が無くて調べられない場合は、無いとせずにIOにする
     *
     * @param path パス
     * @return フォルダならtrue
     */
    static boolean isDirectory(Path path) {
        BasicFileAttributes attributes = attributesOf(path);
        return attributes != null && attributes.isDirectory();
    }

    /**
     * 通常のファイルがあるかを調べる
     * 権限が無くて調べられない場合は、無いとせずにIOにする
     *
     * @param path パス
     * @return 通常のファイルならtrue
     */
    static boolean isRegularFile(Path path) {
        BasicFileAttributes attributes = attributesOf(path);
        return attributes != null && attributes.isRegularFile();
    }

    /** リンクをたどった先の属性を返し、無ければnullを返す */
    private static BasicFileAttributes attributesOf(Path path) {
        try {
            return Files.readAttributes(path, BasicFileAttributes.class);
        } catch (AccessDeniedException error) {
            throw new SpringNbtException(ErrorCode.IO, "権限が無くて調べられない: " + path, error);
        } catch (IOException error) {
            // 無いファイル、途中がファイルのパス、リンク先の無いリンクは、無いものとする
            return null;
        }
    }

    /**
     * directoryの直下から、名前がそのまま一致するフォルダを返す
     * 無ければnull
     *
     * <p>パスをつないで調べると、大文字と小文字を区別しないファイルシステムでは一覧と違う綴りでも見つかるので、一覧から探す
     */
    private static Path childDirectory(Path directory, String name) {
        try (DirectoryStream<Path> entries = Files.newDirectoryStream(directory,
                entry -> entry.getFileName().toString().equals(name))) {
            // 名前が一致するのは、多くても1つ
            for (Path entry : entries) {
                // ファイルは次元の候補にならない
                if (isDirectory(entry)) {
                    return entry;
                }
            }
        } catch (IOException | DirectoryIteratorException error) {
            throw new SpringNbtException(ErrorCode.IO, "dimensionsを走査できない: " + directory, error);
        }

        return null;
    }

    /** フォルダ名として使える部分か */
    private static boolean isFolderName(String part) {
        return !part.isEmpty() && !part.equals(".") && !part.equals("..");
    }

    /** targetがchainのどれかと同じか、その上の階層か */
    private static boolean leadsUp(Path target, List<Path> chain) {
        return chain.stream().anyMatch(passed -> passed.startsWith(target));
    }

    /** 次元の中身にあたるフォルダを直接持つか */
    private static boolean holdsDimension(Path directory) {
        return DIMENSION_CONTENTS.stream().anyMatch(name -> isDirectory(directory.resolve(name)));
    }

    /** 直下のフォルダを返す */
    private static List<Path> childDirectories(Path directory) {
        List<Path> children = new ArrayList<>();

        try (DirectoryStream<Path> entries = Files.newDirectoryStream(directory)) {
            // フォルダだけを集める
            for (Path entry : entries) {
                // ファイルは次元の候補にならない
                if (isDirectory(entry)) {
                    children.add(entry);
                }
            }
        } catch (IOException | DirectoryIteratorException error) {
            throw new SpringNbtException(ErrorCode.IO, "dimensionsを走査できない: " + directory, error);
        }

        return children;
    }

    /** フォルダの実体のパス */
    private static Path realPath(Path directory) {
        try {
            return directory.toRealPath();
        } catch (IOException error) {
            throw new SpringNbtException(ErrorCode.IO, "dimensionsを走査できない: " + directory, error);
        }
    }

    /**
     * directoryの下をたどり、次元のパスをfoundへ足す
     *
     * @param directory たどるフォルダ
     * @param prefix    ここまでの次元のパス
     * @param chain     ワールドのフォルダと、ここまでに通ってきたフォルダの実体のパス
     * @param found     見つけた次元のパス
     */
    private static void collectDimensions(Path directory, String prefix, List<Path> chain, List<String> found) {
        // 直下のフォルダを順に調べる
        for (Path child : childDirectories(directory)) {
            String name = child.getFileName().toString();

            // 次元の中身のフォルダへは降りない
            if (DIMENSION_CONTENTS.contains(name)) {
                continue;
            }

            Path real = realPath(child);

            // 上の階層を指すリンクをたどると、終わらなくなるか、ワールドの外まで調べることになる
            if (leadsUp(real, chain)) {
                continue;
            }

            String relative = prefix + name;

            // 次元の中にさらに次元があることもあるので、下もたどる
            if (holdsDimension(child)) {
                found.add(relative);
            }

            chain.add(real);
            collectDimensions(child, relative + "/", chain, found);
            chain.remove(chain.size() - 1);
        }
    }

    /**
     * 存在する次元のIDを返す
     * L1では標準の3つを固定の順に並べ、そのあとにデータパックの次元をIDの順に並べる
     *
     * @param worldDirectory ワールドのフォルダ
     * @return 次元IDの一覧
     */
    List<String> dimensionIds(Path worldDirectory) {
        List<String> found = new ArrayList<>();

        // L1の標準の次元は固定の順で先に並べる
        if (legacy) {
            for (String[] standard : L1_STANDARD_DIMENSIONS) {
                // 存在する標準の次元だけを数える
                if (hasDimension(worldDirectory, standard[0])) {
                    found.add(standard[0]);
                }
            }
        }

        List<String> extra = new ArrayList<>();
        Path root = worldDirectory.resolve("dimensions");

        // dimensions/が無いワールドには、追加の次元が無い
        if (isDirectory(root)) {
            // ワールドのフォルダやその上を指すリンクもたどらないよう、ワールドの実体から比べる
            List<Path> above = List.of(realPath(worldDirectory), realPath(root));

            // dimensions/<名前空間>/の下を、次元のパスの深さまでたどる
            for (Path namespaceDir : childDirectories(root)) {
                // コロンを含む名前は、次元IDにすると区切りのコロンと見分けられないので、たどらない
                if (namespaceDir.getFileName().toString().contains(":")) {
                    continue;
                }

                Path real = realPath(namespaceDir);

                // 名前空間のフォルダが上の階層を指すリンクなら、たどらない
                if (leadsUp(real, above)) {
                    continue;
                }

                List<Path> chain = new ArrayList<>(above);
                chain.add(real);
                List<String> paths = new ArrayList<>();
                collectDimensions(namespaceDir, "", chain, paths);

                // 見つけたパスに名前空間を付ける
                for (String path : paths) {
                    String dimensionId = namespaceDir.getFileName() + ":" + path;

                    // L1では標準の次元をdimensions/の下からは探さない
                    if (!(legacy && isL1Standard(dimensionId))) {
                        extra.add(dimensionId);
                    }
                }
            }
        }

        // 走査順がファイルシステム依存にならないよう並べる
        Collections.sort(extra);
        found.addAll(extra);
        return found;
    }

    /** L1の標準の次元のIDか */
    private static boolean isL1Standard(String dimensionId) {
        for (String[] standard : L1_STANDARD_DIMENSIONS) {
            // 標準の次元のIDと一致すれば真
            if (dimensionId.equals(standard[0])) {
                return true;
            }
        }

        return false;
    }

    /**
     * プレイヤーデータのフォルダのパス
     *
     * @param worldDirectory ワールドのフォルダ
     * @return パス
     */
    Path playerDirectory(Path worldDirectory) {
        Path result = worldDirectory;

        // フォルダの道を1段ずつ辿る
        for (String part : playerFolder) {
            result = result.resolve(part);
        }

        return result;
    }

    /**
     * 次元のフォルダの下の付随データのファイルのパス
     *
     * @param dimensionDirectory 次元のフォルダ
     * @param name               ファイル名（拡張子なし）
     * @return パス
     * ファイル名にできない名前ならnull
     */
    Path dataFilePath(Path dimensionDirectory, String name) {
        Path result = dimensionDirectory;

        // フォルダの道を1段ずつ辿る
        for (String part : dataFolder) {
            result = result.resolve(part);
        }

        return fileIn(result, name + ".dat");
    }

    /**
     * directoryの下のファイルのパス
     *
     * @param directory フォルダ
     * @param fileName  ファイル名
     * @return パス
     * ファイル名にできない文字を含む名前ならnull
     */
    static Path fileIn(Path directory, String fileName) {
        try {
            return directory.resolve(fileName);
        } catch (InvalidPathException error) {
            // その名前のファイルは作れないので、無いものとして扱う
            return null;
        }
    }

    /**
     * スポーン地点の{@code [x, y, z]}
     *
     * @param data {@code level.dat}の{@code Data}
     * @return 座標
     */
    int[] spawnPos(NbtCompound data) {
        // 1.21.8までは3つの整数に分かれて入っている
        // 1.21.9からはspawnにまとまっているので、あればそちらを読む
        if (legacy && !data.containsKey("spawn")) {
            return new int[] {data.getInt("SpawnX"), data.getInt("SpawnY"), data.getInt("SpawnZ")};
        }

        return data.getCompound("spawn").getIntArray("pos");
    }

    /**
     * スポーン地点の次元ID
     *
     * @param data {@code level.dat}の{@code Data}
     * @return 次元ID
     * @throws SpringNbtException この世代の{@code level.dat}に無い場合（{@code UNSUPPORTED_FEATURE}）
     */
    String spawnDimension(NbtCompound data) {
        // 1.21.8までのlevel.datには、スポーン地点の次元を持つキーが無い
        if (legacy && !data.containsKey("spawn")) {
            throw SpringNbtException.unsupportedFeature("Data.spawnの無いlevel.dat（1.21.8まで）には、スポーン地点の次元が無い");
        }

        return data.getCompound("spawn").getString("dimension");
    }

    /**
     * 難易度（{@code normal}など）
     *
     * @param data {@code level.dat}の{@code Data}
     * @return 難易度
     * @throws SpringNbtException 数値が0〜3の外の場合（{@code MALFORMED_DATA}）
     */
    String difficulty(NbtCompound data) {
        // L1は0〜3の数値で入っている
        if (legacy) {
            byte number = data.getByte("Difficulty");

            if (number < 0 || number >= L1_DIFFICULTIES.length) {
                throw SpringNbtException.malformed("Difficultyが0〜3の外: " + number);
            }

            return L1_DIFFICULTIES[number];
        }

        return data.getCompound("difficulty_settings").getString("difficulty");
    }

    /**
     * ハードコアか
     *
     * @param data {@code level.dat}の{@code Data}
     * @return ハードコアならtrue
     */
    boolean isHardcore(NbtCompound data) {
        // L1はDataの直下に入っている
        if (legacy) {
            return data.getBool("hardcore");
        }

        return data.getCompound("difficulty_settings").getBool("hardcore");
    }
}

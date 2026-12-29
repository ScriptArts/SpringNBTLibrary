package io.github.scriptarts.springnbt.anvil;

/**
 * リージョンの座標
 * 1リージョンは32×32チャンクを担当する
 *
 * @param x リージョンX座標
 * @param z リージョンZ座標
 */
public record RegionPos(int x, int z) {

    /**
     * このリージョンのファイル名（{@code r.X.Z.mca}）
     *
     * @return ファイル名
     */
    public String fileName() {
        return "r." + x + "." + z + ".mca";
    }

    /**
     * {@code r.X.Z.mca}形式のファイル名から座標を得る
     *
     * <p>読んだ座標から{@link #fileName()}で作り直した名前が、入力と同じものだけを受け付ける
     *
     * @param fileName ファイル名
     * @return 座標
     * 解釈できなければnull
     */
    public static RegionPos fromFileName(String fileName) {
        String[] parts = fileName.split("\\.");

        // "r" "<x>" "<z>" "mca"の4つに分かれるはず
        if (parts.length != 4 || !parts[0].equals("r") || !parts[3].equals("mca")) {
            return null;
        }

        RegionPos position;

        try {
            position = new RegionPos(Integer.parseInt(parts[1]), Integer.parseInt(parts[2]));
        } catch (NumberFormatException error) {
            return null;
        }

        // +1や007のような別の書き方は受け付けない
        if (!position.fileName().equals(fileName)) {
            return null;
        }

        return position;
    }
}

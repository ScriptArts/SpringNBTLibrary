package io.github.scriptarts.springnbt.nbt;

import java.math.BigDecimal;
import java.math.MathContext;
import java.math.RoundingMode;

/**
 * 浮動小数点の正準10進表記
 *
 * <p>各言語の標準の数値書式は互いに一致しない
 * 指数表記へ切り替わる閾値も、指数部の桁数も、Eの大文字小文字も処理系ごとに違う
 * そのままではSNBTの出力が言語間で一致しないため、書式をここで固定する
 */
final class CanonicalDecimal {

    /** 固定小数点表記を使う10進指数の下限 */
    private static final int MIN_FIXED_EXPONENT = -4;

    /** 固定小数点表記を使う10進指数の上限 */
    private static final int MAX_FIXED_EXPONENT = 16;

    private CanonicalDecimal() {
        // ユーティリティクラス
    }

    /** binary32を正準10進表記へ変換する */
    static String fromFloat(float value) {
        if (Float.isNaN(value)) {
            return "NaN";
        }

        if (value == Float.POSITIVE_INFINITY) {
            return "Infinity";
        }

        if (value == Float.NEGATIVE_INFINITY) {
            return "-Infinity";
        }

        int target = Float.floatToRawIntBits(value);

        // 0は有効数字が無いので、符号だけを見て書く
        if (value == 0.0f) {
            return zero(target < 0);
        }

        BigDecimal exact = new BigDecimal(value);

        // 有効数字を1桁ずつ増やし、読み戻したときにビットが一致する最短の表記を探す
        for (int precision = 1; precision <= 9; precision++) {
            BigDecimal candidate = exact.round(new MathContext(precision, RoundingMode.HALF_EVEN));

            // binary32の範囲を超える候補は無限大になるので、次の桁へ進む
            if (Float.floatToRawIntBits(Float.parseFloat(candidate.toString())) == target) {
                return format(candidate);
            }
        }

        // 9桁あればbinary32は必ず往復するので、ここへは来ない
        return format(exact.round(new MathContext(9, RoundingMode.HALF_EVEN)));
    }

    /** binary64を正準10進表記へ変換する */
    static String fromDouble(double value) {
        if (Double.isNaN(value)) {
            return "NaN";
        }

        if (value == Double.POSITIVE_INFINITY) {
            return "Infinity";
        }

        if (value == Double.NEGATIVE_INFINITY) {
            return "-Infinity";
        }

        long target = Double.doubleToRawLongBits(value);

        // 0は有効数字が無いので、符号だけを見て書く
        if (value == 0.0) {
            return zero(target < 0);
        }

        BigDecimal exact = new BigDecimal(value);

        // 有効数字を1桁ずつ増やし、読み戻したときにビットが一致する最短の表記を探す
        for (int precision = 1; precision <= 17; precision++) {
            BigDecimal candidate = exact.round(new MathContext(precision, RoundingMode.HALF_EVEN));

            if (Double.doubleToRawLongBits(Double.parseDouble(candidate.toString())) == target) {
                return format(candidate);
            }
        }

        // 17桁あればbinary64は必ず往復するので、ここへは来ない
        return format(exact.round(new MathContext(17, RoundingMode.HALF_EVEN)));
    }

    private static String zero(boolean negative) {
        if (negative) {
            return "-0.0";
        }

        return "0.0";
    }

    /** 0でない値を有効数字へ丸めた結果から、仕様が定める正準表記を組み立てる */
    private static String format(BigDecimal rounded) {
        String unscaled = rounded.unscaledValue().abs().toString();

        // 先頭の数字の位が10進指数になる
        int exponent = unscaled.length() - 1 - rounded.scale();
        String digits = trimTrailingZeros(unscaled);

        return compose(rounded.signum() < 0, digits, exponent);
    }

    /**
     * 末尾のゼロを取り除く
     * すべてゼロなら"0"を残す
     */
    private static String trimTrailingZeros(String digits) {
        int end = digits.length();

        // 末尾から連続するゼロを削る
        while (end > 1 && digits.charAt(end - 1) == '0') {
            end -= 1;
        }

        return digits.substring(0, end);
    }

    /** 数字列と10進指数から最終的な文字列を組み立てる */
    private static String compose(boolean negative, String digits, int exponent) {
        StringBuilder builder = new StringBuilder();

        if (negative) {
            builder.append('-');
        }

        // 値が0のときは指数に関わらず0.0と書く
        if (digits.equals("0")) {
            builder.append("0.0");
            return builder.toString();
        }

        if (exponent < MIN_FIXED_EXPONENT || exponent > MAX_FIXED_EXPONENT) {
            // 指数表記
            builder.append(digits.charAt(0));
            builder.append('.');

            // 2桁目以降があれば小数点のうしろへ回す
            if (digits.length() > 1) {
                builder.append(digits, 1, digits.length());
            } else {
                builder.append('0');
            }

            builder.append('E');
            builder.append(exponent);
            return builder.toString();
        }

        if (exponent >= 0) {
            // 整数部は先頭 (exponent + 1)桁
            // 足りなければ数字の右側をゼロで埋める
            int integerDigits = exponent + 1;

            // 整数部が数字の並びに収まるなら、そのまま切り出す
            if (digits.length() >= integerDigits) {
                builder.append(digits, 0, integerDigits);
            } else {
                builder.append(digits);

                // 数字が足りない分は0で埋めて桁を合わせる
                for (int i = digits.length(); i < integerDigits; i++) {
                    builder.append('0');
                }
            }

            builder.append('.');

            // 整数部で使い切らなかった数字が小数部になる
            if (digits.length() > integerDigits) {
                builder.append(digits, integerDigits, digits.length());
            } else {
                builder.append('0');
            }

            return builder.toString();
        }

        // 指数が負なら"0."に続けてゼロを詰めてから数字を置く
        builder.append("0.");

        // 指数の絶対値より1個少ない0を並べ、0.000...の形にする
        for (int i = 0; i < (-exponent) - 1; i++) {
            builder.append('0');
        }

        builder.append(digits);
        return builder.toString();
    }
}

package io.github.scriptarts.springnbt.internal;

import static org.junit.jupiter.api.Assertions.assertArrayEquals;
import static org.junit.jupiter.api.Assertions.assertTrue;

import java.util.zip.Deflater;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;

/** 圧縮の後始末の単体テスト */
class CompressionsTest {

    @Test
    @DisplayName("zlibで圧縮したあとにDeflaterを終了する")
    void zlibEndsTheDeflater() {
        RecordingDeflater deflater = new RecordingDeflater();
        byte[] compressed = Compressions.zlib(new byte[100], deflater);

        // 終了しないと、GCが動くまでネイティブメモリが解放されない
        assertTrue(deflater.ended);
        assertArrayEquals(new byte[100], Compressions.unzlib(compressed, -1));
    }

    /** endが呼ばれたかを覚えるDeflater */
    private static final class RecordingDeflater extends Deflater {

        private boolean ended;

        RecordingDeflater() {
            super(Deflater.BEST_COMPRESSION);
        }

        @Override
        public void end() {
            ended = true;
            super.end();
        }
    }
}

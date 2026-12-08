package day.killjoy.app.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

/**
 * Minimal ISO/IEC 18004 QR code encoder (Byte mode, error correction level L,
 * versions 1–6, up to 134 UTF-8 bytes) for displaying sign-in addresses without
 * pulling in an external barcode dependency.
 */
object QrCode {
    data class Matrix(val size: Int, val modules: BooleanArray) {
        operator fun get(x: Int, y: Int): Boolean = modules[y * size + x]
    }

    private data class VersionSpec(
        val version: Int,
        val totalCodewords: Int,
        val ecCodewordsPerBlock: Int,
        val numBlocks: Int,
        val alignmentCenters: IntArray,
    ) {
        val size: Int get() = 17 + 4 * version
        val dataCodewords: Int get() = totalCodewords - ecCodewordsPerBlock * numBlocks
    }

    // ISO/IEC 18004 Table 7 & Table 9 for error correction level L (all single-group blocks).
    private val specs = arrayOf(
        VersionSpec(1, 26, 7, 1, intArrayOf()),
        VersionSpec(2, 44, 10, 1, intArrayOf(6, 18)),
        VersionSpec(3, 70, 15, 1, intArrayOf(6, 22)),
        VersionSpec(4, 100, 20, 1, intArrayOf(6, 26)),
        VersionSpec(5, 134, 26, 1, intArrayOf(6, 30)),
        VersionSpec(6, 172, 18, 2, intArrayOf(6, 34)),
    )

    fun encode(text: String): Matrix {
        val payload = text.toByteArray(Charsets.UTF_8)
        val spec = specs.firstOrNull { payload.size + 2 <= it.dataCodewords }
            ?: error("QR payload too long (${payload.size} bytes)")

        val data = buildDataCodewords(payload, spec.dataCodewords)
        val allCodewords = interleaveWithEc(data, spec)

        val n = spec.size
        val dark = BooleanArray(n * n)
        val func = BooleanArray(n * n)

        fun setFunc(x: Int, y: Int, isDark: Boolean) {
            dark[y * n + x] = isDark
            func[y * n + x] = true
        }

        // Finder patterns + separators.
        fun drawFinder(cx: Int, cy: Int) {
            for (dy in -4..4) {
                for (dx in -4..4) {
                    val x = cx + dx
                    val y = cy + dy
                    if (x !in 0 until n || y !in 0 until n) continue
                    val dist = maxOf(kotlin.math.abs(dx), kotlin.math.abs(dy))
                    setFunc(x, y, dist != 2 && dist != 4)
                }
            }
        }
        drawFinder(3, 3)
        drawFinder(n - 4, 3)
        drawFinder(3, n - 4)

        // Timing patterns.
        for (i in 8 until n - 8) {
            setFunc(i, 6, i % 2 == 0)
            setFunc(6, i, i % 2 == 0)
        }

        // Alignment patterns.
        for (cy in spec.alignmentCenters) {
            for (cx in spec.alignmentCenters) {
                if (func[cy * n + cx]) continue
                for (dy in -2..2) {
                    for (dx in -2..2) {
                        val dist = maxOf(kotlin.math.abs(dx), kotlin.math.abs(dy))
                        setFunc(cx + dx, cy + dy, dist != 1)
                    }
                }
            }
        }

        // Reserve format information areas (written after masking) + dark module.
        for (i in 0..8) {
            if (i != 6) {
                setFunc(8, i, false)
                setFunc(i, 8, false)
            }
        }
        for (i in 0 until 8) setFunc(n - 1 - i, 8, false)
        for (i in 0 until 7) setFunc(8, n - 1 - i, false)
        setFunc(8, n - 8, true)

        // Place data bits in zig-zag columns, applying mask pattern 0 ((x + y) % 2 == 0).
        var bitIndex = 0
        val totalBits = allCodewords.size * 8
        var right = n - 1
        var upward = true
        while (right >= 1) {
            if (right == 6) right -= 1
            for (step in 0 until n) {
                val y = if (upward) n - 1 - step else step
                for (dx in 0..1) {
                    val x = right - dx
                    if (func[y * n + x]) continue
                    val bit = if (bitIndex < totalBits) {
                        ((allCodewords[bitIndex ushr 3].toInt() ushr (7 - (bitIndex and 7))) and 1) != 0
                    } else {
                        false
                    }
                    bitIndex += 1
                    val masked = if ((x + y) % 2 == 0) !bit else bit
                    dark[y * n + x] = masked
                }
            }
            right -= 2
            upward = !upward
        }

        // Format info for EC level L (01) and mask 0 (000) -> 5-bit data 01000, BCH + XOR 0x5412 = 0x77C4.
        val formatBits = 0x77C4
        for (i in 0..5) setFunc(8, i, ((formatBits ushr i) and 1) != 0)
        setFunc(8, 7, ((formatBits ushr 6) and 1) != 0)
        setFunc(8, 8, ((formatBits ushr 7) and 1) != 0)
        setFunc(7, 8, ((formatBits ushr 8) and 1) != 0)
        for (i in 9..14) setFunc(14 - i, 8, ((formatBits ushr i) and 1) != 0)

        for (i in 0..7) setFunc(n - 1 - i, 8, ((formatBits ushr i) and 1) != 0)
        for (i in 8..14) setFunc(8, n - 15 + i, ((formatBits ushr i) and 1) != 0)

        return Matrix(n, dark)
    }

    private fun buildDataCodewords(payload: ByteArray, capacity: Int): ByteArray {
        val bits = mutableListOf<Int>()
        fun pushBits(value: Int, count: Int) {
            for (i in count - 1 downTo 0) bits += (value ushr i) and 1
        }
        // Byte mode indicator (0100) + 8-bit character count (versions 1..9).
        pushBits(0b0100, 4)
        pushBits(payload.size, 8)
        for (b in payload) pushBits(b.toInt() and 0xFF, 8)
        // Terminator (up to 4 zero bits) and pad to byte boundary.
        val capBits = capacity * 8
        repeat(minOf(4, capBits - bits.size)) { bits += 0 }
        while (bits.size % 8 != 0) bits += 0

        val out = ByteArray(capacity)
        var byteIdx = 0
        var i = 0
        while (i < bits.size) {
            var v = 0
            for (b in 0..7) v = (v shl 1) or bits[i + b]
            out[byteIdx++] = v.toByte()
            i += 8
        }
        var padToggle = false
        while (byteIdx < capacity) {
            out[byteIdx++] = (if (padToggle) 0x11 else 0xEC).toByte()
            padToggle = !padToggle
        }
        return out
    }

    private fun interleaveWithEc(data: ByteArray, spec: VersionSpec): ByteArray {
        val blockDataLen = spec.dataCodewords / spec.numBlocks
        val gen = rsGenerator(spec.ecCodewordsPerBlock)
        val dataBlocks = Array(spec.numBlocks) { b ->
            data.copyOfRange(b * blockDataLen, (b + 1) * blockDataLen)
        }
        val ecBlocks = Array(spec.numBlocks) { b ->
            rsRemainder(dataBlocks[b], gen)
        }
        val out = ByteArray(spec.totalCodewords)
        var idx = 0
        for (i in 0 until blockDataLen) {
            for (b in 0 until spec.numBlocks) out[idx++] = dataBlocks[b][i]
        }
        for (i in 0 until spec.ecCodewordsPerBlock) {
            for (b in 0 until spec.numBlocks) out[idx++] = ecBlocks[b][i]
        }
        return out
    }

    private fun gfMul(a: Int, b: Int): Int {
        var x = a
        var y = b
        var r = 0
        repeat(8) {
            if ((y and 1) != 0) r = r xor x
            val hi = x and 0x80
            x = (x shl 1) and 0xFF
            if (hi != 0) x = x xor 0x1D
            y = y ushr 1
        }
        return r
    }

    private fun rsGenerator(degree: Int): IntArray {
        var poly = intArrayOf(1)
        var root = 1
        repeat(degree) {
            val next = IntArray(poly.size + 1)
            for (i in poly.indices) {
                next[i] = next[i] xor poly[i]
                next[i + 1] = next[i + 1] xor gfMul(poly[i], root)
            }
            poly = next
            root = gfMul(root, 2)
        }
        return poly
    }

    private fun rsRemainder(data: ByteArray, gen: IntArray): ByteArray {
        val ecLen = gen.size - 1
        val rem = IntArray(ecLen)
        for (byte in data) {
            val factor = (byte.toInt() and 0xFF) xor rem[0]
            for (i in 0 until ecLen - 1) rem[i] = rem[i + 1]
            rem[ecLen - 1] = 0
            for (i in 0 until ecLen) {
                rem[i] = rem[i] xor gfMul(gen[i + 1], factor)
            }
        }
        return ByteArray(ecLen) { rem[it].toByte() }
    }
}

@Composable
fun QrCodeView(
    text: String,
    modifier: Modifier = Modifier,
    size: Dp = 188.dp,
    dark: Color = colors.ink,
    light: Color = colors.page,
) {
    val matrix = remember(text) { runCatching { QrCode.encode(text) }.getOrNull() } ?: return
    Canvas(
        modifier = modifier
            .size(size)
            .semantics { contentDescription = "QR code for sign-in address" },
    ) {
        val quiet = 2
        val total = matrix.size + quiet * 2
        val cell = this.size.minDimension / total
        drawRect(color = light, size = this.size)
        for (y in 0 until matrix.size) {
            for (x in 0 until matrix.size) {
                if (matrix[x, y]) {
                    drawRect(
                        color = dark,
                        topLeft = Offset((x + quiet) * cell, (y + quiet) * cell),
                        size = Size(cell + 0.5f, cell + 0.5f),
                    )
                }
            }
        }
    }
}

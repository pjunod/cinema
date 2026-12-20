@file:androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)

package tv.plurx.app.data

import android.app.Application
import androidx.media3.common.C
import androidx.media3.common.DataReader
import androidx.media3.common.Format
import androidx.media3.common.MimeTypes
import androidx.media3.common.util.ParsableByteArray
import androidx.media3.extractor.DefaultExtractorInput
import androidx.media3.extractor.DefaultExtractorsFactory
import androidx.media3.extractor.Extractor
import androidx.media3.extractor.ExtractorOutput
import androidx.media3.extractor.PositionHolder
import androidx.media3.extractor.SeekMap
import androidx.media3.extractor.TrackOutput
import java.io.EOFException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * [PACKAGED_VIDEO] restates what this Media3 version's file readers do, so it
 * goes stale silently when the library moves. These run the readers a direct
 * play uses over one small file per packaging and hold the table to the result.
 *
 * The files are three 64x36 frames each, written by ffmpeg, except the
 * Video-for-Windows Matroska one, which ffmpeg cannot write for MPEG-4: its
 * frames are an ffmpeg AVI's, re-wrapped by hand the way a remux from AVI
 * leaves them.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [35], application = Application::class)
class VideoPackagingReadersTest {
    private data class Fixture(val file: String, val codec: String, val packaging: VideoPackaging)

    /** `container` is the file extension, which is how the server names one. */
    private val fixtures = listOf(
        Fixture("mpeg4.mp4", "mpeg4", VideoPackaging("mp4")),
        Fixture("mpeg4.mov", "mpeg4", VideoPackaging("mov")),
        Fixture("mpeg4-native.mkv", "mpeg4", VideoPackaging("mkv")),
        Fixture("mpeg4-vfw.mkv", "mpeg4", VideoPackaging("mkv", track = "vfw")),
    )

    /** The Media3 sample type each claimed codec's decoder is looked up by. */
    private val sampleTypes = mapOf("mpeg4" to MimeTypes.VIDEO_MP4V)

    @Test
    fun aClaimedPackagingIsOneTheReadersTurnIntoThatCodecsTrack() {
        for (fixture in fixtures) {
            val claimed = fixture.packaging in PACKAGED_VIDEO.getValue(fixture.codec)
            val read = videoSampleType(fixture.file)
            // A file the readers get nothing from would pass as "unclaimed"
            // whatever it holds: every fixture must yield a video track.
            assertNotNull("${fixture.file} yields no video track", read)
            assertEquals(
                "${fixture.file} reads as $read",
                claimed,
                read == sampleTypes.getValue(fixture.codec),
            )
        }
    }

    @Test
    fun everyClaimedPackagingHasAFileHere() {
        // An entry with no file would be a claim nothing checks, and one whose
        // container the client never direct-plays would be a claim nothing uses.
        val covered = fixtures.map { it.codec to it.packaging }.toSet()
        val containers = DIRECT_PLAY_CONTAINERS.split(',')
        for ((codec, packagings) in PACKAGED_VIDEO) {
            for (packaging in packagings) {
                assertTrue("$codec in $packaging has no fixture", (codec to packaging) in covered)
                assertTrue("$codec in $packaging is not a direct-play container", packaging.container in containers)
            }
        }
    }

    /** The sample type of the file's video track, or null when it yields none. */
    private fun videoSampleType(name: String): String? {
        val bytes = checkNotNull(javaClass.classLoader?.getResourceAsStream("video-packaging/$name")) {
            "missing fixture $name"
        }.use { it.readBytes() }
        var position = 0
        val reader = DataReader { target, offset, length ->
            if (position >= bytes.size) {
                C.RESULT_END_OF_INPUT
            } else {
                val count = minOf(length, bytes.size - position)
                bytes.copyInto(target, offset, position, position + count)
                position += count
                count
            }
        }
        fun input() = DefaultExtractorInput(reader, position.toLong(), bytes.size.toLong())

        val extractor = DefaultExtractorsFactory().createExtractors().firstOrNull { candidate ->
            position = 0
            runCatching { candidate.sniff(input()) }.getOrDefault(false)
        } ?: return null

        val video = mutableListOf<Format>()
        var tracksEnded = false
        extractor.init(object : ExtractorOutput {
            override fun track(id: Int, type: Int): TrackOutput = object : TrackOutput {
                override fun format(format: Format) {
                    if (type == C.TRACK_TYPE_VIDEO) video += format
                }

                override fun sampleData(
                    input: DataReader,
                    length: Int,
                    allowEndOfInput: Boolean,
                    sampleDataPart: Int,
                ): Int {
                    val count = input.read(ByteArray(length), 0, length)
                    if (count == C.RESULT_END_OF_INPUT && !allowEndOfInput) throw EOFException()
                    return count
                }

                override fun sampleData(data: ParsableByteArray, length: Int, sampleDataPart: Int) =
                    data.skipBytes(length)

                override fun sampleMetadata(
                    timeUs: Long,
                    flags: Int,
                    size: Int,
                    offset: Int,
                    cryptoData: TrackOutput.CryptoData?,
                ) = Unit
            }

            override fun endTracks() {
                tracksEnded = true
            }

            override fun seekMap(seekMap: SeekMap) = Unit
        })

        position = 0
        var source = input()
        val seek = PositionHolder()
        var steps = 0
        while (!tracksEnded && steps++ < 10_000) {
            when (extractor.read(source, seek)) {
                Extractor.RESULT_END_OF_INPUT -> break
                Extractor.RESULT_SEEK -> {
                    position = seek.position.toInt()
                    source = input()
                }
            }
        }
        return video.lastOrNull()?.sampleMimeType
    }
}

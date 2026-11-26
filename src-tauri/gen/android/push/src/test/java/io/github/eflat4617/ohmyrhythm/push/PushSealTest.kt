package io.github.eflat4617.ohmyrhythm.push

import java.io.File
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * PushSeal against crates/device-sync/tests/golden/push-sealed.ndjson, which Python's
 * `cryptography` made and the Rust reference (crates/device-sync/src/push.rs) reads too: each line
 * opens to its payload from its data map, and not with another key, another device or a flipped bit.
 * Run with `./gradlew :push:testDebugUnitTest` (docs/ANDROID.md "Server push").
 */
class PushSealTest {
  private class Line(val key: ByteArray, val device: String, val payload: String, val sealed: ByteArray, val data: Map<String, String>)

  // The golden lines' fields are plain strings; a payload's own quotes are escaped JSON.
  private fun field(line: String, name: String): String {
    val start = line.indexOf("\"$name\":\"") + name.length + 4
    val out = StringBuilder()
    var index = start
    while (line[index] != '"') {
      if (line[index] == '\\') {
        index += 1
        out.append(if (line[index] == 'n') '\n' else line[index])
      } else {
        out.append(line[index])
      }
      index += 1
    }
    return out.toString()
  }

  private fun golden(): List<Line> {
    var dir: File? = File("").absoluteFile
    while (dir != null && !File(dir, "crates/device-sync/tests/golden/push-sealed.ndjson").isFile) dir = dir.parentFile
    val file = File(dir ?: error("the repository's golden text is not above ${File("").absolutePath}"), "crates/device-sync/tests/golden/push-sealed.ndjson")
    return file.readLines().filter(String::isNotBlank).map { line ->
      val data = line.substringAfter("\"data\":")
      Line(
        PushSeal.unhex(field(line, "key"))!!,
        field(line, "device"),
        field(line, "payload"),
        PushSeal.unhex(field(line, "sealed"))!!,
        mapOf("v" to field(data, "v"), "c" to field(data, "c")),
      )
    }
  }

  @Test
  fun everyGoldenLineOpensToItsPayloadFromItsDataMap() {
    val lines = golden()
    assertEquals(2, lines.size)
    for (line in lines) {
      val sealed = PushSeal.sealedOf(line.data)
      assertArrayEquals(line.sealed, sealed)
      val opened = PushSeal.open(line.key, line.device, sealed!!)
      assertNotNull(opened)
      assertEquals(line.payload, String(opened!!, Charsets.UTF_8))
    }
  }

  @Test
  fun aPayloadOpensForItsKeyAndDeviceOnly() {
    val line = golden().first()
    val otherKey = line.key.copyOf().also { it[0] = (it[0].toInt() xor 1).toByte() }
    assertNull(PushSeal.open(otherKey, line.device, line.sealed))
    assertNull(PushSeal.open(line.key, "0190d5c7-3333-7444-8555-666677778888", line.sealed))
    val flipped = line.sealed.copyOf().also { it[20] = (it[20].toInt() xor 1).toByte() }
    assertNull(PushSeal.open(line.key, line.device, flipped))
    assertNull(PushSeal.open(line.key, line.device, line.sealed.copyOf(27)))
    assertNull(PushSeal.open(line.key.copyOf(31), line.device, line.sealed))
  }

  @Test
  fun onlyThisFormatOfDataMessageIsRead() {
    val line = golden().first()
    assertNull(PushSeal.sealedOf(mapOf("c" to line.data.getValue("c"))))
    assertNull(PushSeal.sealedOf(mapOf("v" to "2", "c" to line.data.getValue("c"))))
    assertNull(PushSeal.sealedOf(mapOf("v" to "1", "c" to line.data.getValue("c") + "=")))
    assertNull(PushSeal.sealedOf(mapOf("v" to "1", "c" to "a+b/")))
    assertNull(PushSeal.sealedOf(mapOf("v" to "1", "c" to "A".repeat(PushSeal.MAX_SEALED_TEXT + 1))))
    assertNull(PushSeal.sealedOf(mapOf("v" to "1")))
  }
}

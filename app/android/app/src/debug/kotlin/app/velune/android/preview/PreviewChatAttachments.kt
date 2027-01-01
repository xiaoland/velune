package app.velune.android.preview

import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Typeface
import app.velune.android.ChatAttachmentActions
import app.velune.android.ConversationState
import app.velune.android.TranscriptEntry
import app.velune.bindings.application.AttachmentContent
import app.velune.bindings.application.AttachmentRange
import app.velune.bindings.application.DeliveredBlock
import app.velune.bindings.application.DeliveredImageSource
import app.velune.bindings.application.DeliveredMessage
import app.velune.bindings.conversation.MessageRole
import java.io.ByteArrayOutputStream
import kotlinx.coroutines.delay

internal object PreviewChatAttachments {
    fun state(): ConversationState = PreviewFixtures.completedConversation().run {
        copy(
            transcript = transcript.copy(
                entries = listOf(
                TranscriptEntry.Message("inventory-media", DeliveredMessage(
                    1u, true, "inventory-media", MessageRole.USER, null, listOf(
                        DeliveredBlock.Text("请核对这周的库存分布和随附的盘点报告。"),
                        DeliveredBlock.Image("image/png", DeliveredImageSource.Path("/example/库存分布.png")),
                        DeliveredBlock.File("/example/仓库盘点报告.pdf", 1_346_538uL),
                    ),
                )),
                PreviewFixtures.textEntry("inventory-reply", MessageRole.ASSISTANT, "我会先核对各仓库的库存分布，再与盘点报告逐项比对。"),
            ),
                editable = emptyMap(),
            ),
        )
    }

    val report = "%PDF-1.4\n%%EOF".toByteArray(Charsets.US_ASCII).copyOf(3 * 1024 * 1024)
    val actions = ChatAttachmentActions("gallery:stock-report:v1") { _, _, index, range ->
        if (index == 1u) {
            delay(200)
            AttachmentContent("image/png", stockChart())
        } else {
            delay(10_000)
            val part = range ?: AttachmentRange(0uL, report.size.toUInt())
            val start = part.offset.toInt()
            val end = minOf(report.size, start + part.length.toInt())
            AttachmentContent("application/pdf", report.copyOfRange(start, end), report.size.toULong())
        }
    }

    private fun stockChart(): ByteArray {
        val bitmap = Bitmap.createBitmap(720, 440, Bitmap.Config.ARGB_8888)
        val canvas = Canvas(bitmap)
        canvas.drawColor(Color.rgb(239, 244, 240))
        val paint = Paint(Paint.ANTI_ALIAS_FLAG)
        paint.color = Color.rgb(30, 48, 40)
        paint.textSize = 34f
        paint.typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
        canvas.drawText("Inventory by warehouse", 48f, 66f, paint)
        paint.textSize = 20f
        paint.typeface = Typeface.DEFAULT
        canvas.drawText("Units available this week", 48f, 102f, paint)
        val labels = listOf("North", "West", "Central", "South")
        val values = listOf(420, 385, 260, 185)
        labels.forEachIndexed { index, label ->
            val y = 139f + 65 * index
            paint.color = Color.rgb(30, 48, 40)
            canvas.drawText(label, 48f, y + 29, paint)
            paint.color = Color.rgb(65, 115, 93)
            canvas.drawRoundRect(150f, y, 150f + values[index], y + 39, 9f, 9f, paint)
            paint.color = Color.rgb(30, 48, 40)
            canvas.drawText(values[index].toString(), 165f + values[index], y + 28, paint)
        }
        return ByteArrayOutputStream().use { output ->
            bitmap.compress(Bitmap.CompressFormat.PNG, 100, output)
            bitmap.recycle()
            output.toByteArray()
        }
    }
}

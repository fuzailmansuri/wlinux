package org.wlinux.app.llm

import org.json.JSONArray
import org.json.JSONObject
import java.io.BufferedReader
import java.io.IOException
import java.io.InputStreamReader
import java.net.HttpURLConnection
import java.net.URL

data class ChatMessage(
    val role: String,
    val content: String,
    val timestampMs: Long = System.currentTimeMillis(),
)

data class EndpointHealth(
    val ok: Boolean,
    val latencyMs: Long,
    val models: List<String> = emptyList(),
    val error: String? = null,
)

/**
 * OpenAI-compatible HTTP client supporting local llama-server, Ollama, and
 * Meta Muse Glimmer 1.5 (muse-inference or llama.cpp/Ollama on LAN).
 */
object LlmClient {
    private const val CONNECT_TIMEOUT_MS = 8_000
    private const val READ_TIMEOUT_MS = 120_000

    fun normalizeBaseUrl(raw: String): String {
        val trimmed = raw.trim().trimEnd('/')
        if (trimmed.isEmpty()) return "http://127.0.0.1:8080"
        return if (trimmed.startsWith("http://") || trimmed.startsWith("https://")) trimmed else "http://$trimmed"
    }

    /** Probe `/v1/models` (or `/health`) and return latency plus advertised model IDs. */
    fun checkHealth(rawBaseUrl: String, apiKey: String = ""): EndpointHealth {
        val base = normalizeBaseUrl(rawBaseUrl)
        val started = System.currentTimeMillis()
        return try {
            val conn = openConnection("$base/v1/models", "GET", apiKey, timeoutReadMs = 8_000)
            try {
                val code = conn.responseCode
                val body = readBody(conn)
                val latency = System.currentTimeMillis() - started
                if (code in 200..299) {
                    EndpointHealth(ok = true, latencyMs = latency, models = parseModelIds(body))
                } else {
                    // Fallback to llama.cpp /health endpoint.
                    val hConn = openConnection("$base/health", "GET", apiKey, timeoutReadMs = 5_000)
                    try {
                        val hCode = hConn.responseCode
                        if (hCode in 200..299) {
                            EndpointHealth(ok = true, latencyMs = System.currentTimeMillis() - started)
                        } else {
                            EndpointHealth(ok = false, latencyMs = latency, error = "HTTP $code")
                        }
                    } finally {
                        hConn.disconnect()
                    }
                }
            } finally {
                conn.disconnect()
            }
        } catch (e: IOException) {
            EndpointHealth(
                ok = false,
                latencyMs = System.currentTimeMillis() - started,
                error = e.message ?: e.javaClass.simpleName,
            )
        }
    }

    /** Send a non-streaming chat completion request and return the assistant reply. */
    fun chat(
        rawBaseUrl: String,
        modelName: String,
        messages: List<ChatMessage>,
        systemPrompt: String,
        temperature: Double = 0.35,
        maxTokens: Int = 1024,
        reasoningEffort: String? = null,
        apiKey: String = "",
    ): String {
        val base = normalizeBaseUrl(rawBaseUrl)
        val url = if (base.endsWith("/v1")) "$base/chat/completions" else "$base/v1/chat/completions"

        val payload = JSONObject().apply {
            put("model", modelName)
            put("temperature", temperature)
            put("max_tokens", maxTokens)
            put("stream", false)
            if (!reasoningEffort.isNullOrBlank()) {
                put("reasoning_effort", reasoningEffort)
            }
            val arr = JSONArray()
            if (systemPrompt.isNotBlank()) {
                arr.put(JSONObject().put("role", "system").put("content", systemPrompt))
            }
            messages.forEach { msg ->
                arr.put(JSONObject().put("role", msg.role).put("content", msg.content))
            }
            put("messages", arr)
        }

        val conn = openConnection(url, "POST", apiKey, timeoutReadMs = READ_TIMEOUT_MS)
        try {
            conn.doOutput = true
            conn.setRequestProperty("Content-Type", "application/json")
            conn.outputStream.use { it.write(payload.toString().toByteArray(Charsets.UTF_8)) }

            val code = conn.responseCode
            val body = readBody(conn)
            if (code !in 200..299) {
                throw IOException("Server returned HTTP $code: ${body.take(240)}")
            }
            val root = JSONObject(body)
            val choices = root.optJSONArray("choices")
                ?: throw IOException("Response missing choices array")
            if (choices.length() == 0) throw IOException("Server returned no completion choices")
            val message = choices.getJSONObject(0).optJSONObject("message")
                ?: throw IOException("Response choice missing message object")
            return message.optString("content").trim().ifEmpty {
                message.optString("reasoning_content").trim()
            }
        } finally {
            conn.disconnect()
        }
    }

    private fun openConnection(url: String, method: String, apiKey: String, timeoutReadMs: Int): HttpURLConnection {
        val conn = URL(url).openConnection() as HttpURLConnection
        conn.requestMethod = method
        conn.connectTimeout = CONNECT_TIMEOUT_MS
        conn.readTimeout = timeoutReadMs
        conn.setRequestProperty("Accept", "application/json")
        if (apiKey.isNotBlank()) {
            conn.setRequestProperty("Authorization", "Bearer $apiKey")
        }
        return conn
    }

    private fun readBody(conn: HttpURLConnection): String {
        val stream = (if (conn.responseCode in 200..299) conn.inputStream else conn.errorStream) ?: return ""
        return BufferedReader(InputStreamReader(stream, Charsets.UTF_8)).use { it.readText() }
    }

    private fun parseModelIds(json: String): List<String> = try {
        val data = JSONObject(json).optJSONArray("data") ?: return emptyList()
        buildList {
            for (i in 0 until data.length()) {
                val id = data.optJSONObject(i)?.optString("id").orEmpty()
                if (id.isNotBlank()) add(id)
            }
        }
    } catch (_: Exception) {
        emptyList()
    }
}

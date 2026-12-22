package org.wlinux.app.llm

import android.content.Context
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch
import org.wlinux.app.runtime.Rootfs
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL

enum class EndpointMode(val label: String) {
    LOCAL_PHONE("On-Device (8 GB)"),
    REMOTE_LAN("Remote / LAN"),
}

data class DownloadState(
    val modelId: String,
    val bytesDone: Long,
    val bytesTotal: Long,
) {
    val fraction: Float
        get() = if (bytesTotal > 0) (bytesDone.toFloat() / bytesTotal.toFloat()).coerceIn(0f, 1f) else 0f
}

data class LlmState(
    val installedIds: Set<String> = emptySet(),
    val activeModelId: String = LlmCatalog.DEFAULT_LOCAL_MODEL_ID,
    val endpointMode: EndpointMode = EndpointMode.LOCAL_PHONE,
    val localBaseUrl: String = "http://127.0.0.1:8080",
    val remoteBaseUrl: String = "http://192.168.1.100:8000",
    val remoteModelName: String = "meta-models/Muse-Glimmer-1.5-30B-GGUF",
    val remoteApiKey: String = "",
    val reasoningEffort: String = "medium",
    val gpuConfig: GpuRuntimeConfig = GpuRuntimeConfig(),
    val download: DownloadState? = null,
    val statusNote: String? = null,
    val error: String? = null,
) {
    val activeModel: LlmModel
        get() = LlmCatalog.byId(activeModelId) ?: LlmCatalog.models.first()

    val effectiveBaseUrl: String
        get() = if (endpointMode == EndpointMode.REMOTE_LAN) remoteBaseUrl else localBaseUrl

    val effectiveModelName: String
        get() = if (endpointMode == EndpointMode.REMOTE_LAN) remoteModelName else activeModel.fileName
}

/** Manages GGUF downloads, saved GPU/endpoint settings, and launch scripts for wlinux. */
object LlmManager {
    private const val PREFS = "llm_prefs"
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var downloadJob: Job? = null
    private var loaded = false

    private val _state = MutableStateFlow(LlmState())
    val state: StateFlow<LlmState> = _state.asStateFlow()

    fun modelsDir(context: Context): File =
        File(context.filesDir, "llm/models").apply { mkdirs() }

    fun modelFile(context: Context, model: LlmModel): File =
        File(modelsDir(context), model.fileName)

    fun load(context: Context) {
        val hw = GpuOptimizer.detectHardware(context)
        val p = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        val installed = LlmCatalog.localModels()
            .filter { modelFile(context, it).let { f -> f.isFile && f.length() > 1024 } }
            .map { it.id }
            .toSet()

        val modeName = p.getString("endpointMode", EndpointMode.LOCAL_PHONE.name)
        val mode = EndpointMode.entries.firstOrNull { it.name == modeName } ?: EndpointMode.LOCAL_PHONE
        val presetName = p.getString("gpuPreset", GpuPreset.BALANCED_8GB.name)
        val preset = GpuPreset.entries.firstOrNull { it.name == presetName } ?: GpuPreset.BALANCED_8GB
        val basePreset = GpuOptimizer.presetConfig(preset, hw)

        val kvKey = KvCacheType.entries.firstOrNull { it.name == p.getString("kvKey", null) } ?: basePreset.kvKeyType
        val kvVal = KvCacheType.entries.firstOrNull { it.name == p.getString("kvVal", null) } ?: basePreset.kvValueType

        val gpuCfg = GpuRuntimeConfig(
            preset = preset,
            useGpu = p.getBoolean("useGpu", basePreset.useGpu),
            gpuLayers = p.getInt("gpuLayers", basePreset.gpuLayers),
            threads = p.getInt("threads", basePreset.threads),
            contextSize = p.getInt("contextSize", basePreset.contextSize),
            batchSize = p.getInt("batchSize", basePreset.batchSize),
            ubatchSize = p.getInt("ubatchSize", basePreset.ubatchSize),
            flashAttention = p.getBoolean("flashAttn", basePreset.flashAttention),
            mmap = p.getBoolean("mmap", basePreset.mmap),
            mlock = p.getBoolean("mlock", basePreset.mlock),
            kvKeyType = kvKey,
            kvValueType = kvVal,
            lowPower = p.getBoolean("lowPower", basePreset.lowPower),
        )

        _state.value = LlmState(
            installedIds = installed,
            activeModelId = p.getString("activeModelId", LlmCatalog.DEFAULT_LOCAL_MODEL_ID)
                ?: LlmCatalog.DEFAULT_LOCAL_MODEL_ID,
            endpointMode = mode,
            localBaseUrl = p.getString("localBaseUrl", "http://127.0.0.1:8080") ?: "http://127.0.0.1:8080",
            remoteBaseUrl = p.getString("remoteBaseUrl", "http://192.168.1.100:8000") ?: "http://192.168.1.100:8000",
            remoteModelName = p.getString("remoteModelName", "meta-models/Muse-Glimmer-1.5-30B-GGUF")
                ?: "meta-models/Muse-Glimmer-1.5-30B-GGUF",
            remoteApiKey = p.getString("remoteApiKey", "") ?: "",
            reasoningEffort = p.getString("reasoningEffort", "medium") ?: "medium",
            gpuConfig = gpuCfg,
        )
        loaded = true
    }

    fun ensureLoaded(context: Context) {
        if (!loaded) load(context)
    }

    fun selectModel(context: Context, model: LlmModel) {
        val nextMode = if (model.isRemoteOnly) EndpointMode.REMOTE_LAN else EndpointMode.LOCAL_PHONE
        val nextRemoteModel = if (model.isRemoteOnly) model.fileName else _state.value.remoteModelName
        val nextRemoteUrl = if (model.isRemoteOnly) {
            val current = _state.value.remoteBaseUrl
            if (current.contains(":8000") || current.contains(":11434") || current.contains(":8080")) {
                current.replace(Regex(":(8000|11434|8080)(?=/|$)"), ":${model.backendHint.defaultPort}")
            } else current
        } else _state.value.remoteBaseUrl

        _state.update {
            it.copy(
                activeModelId = model.id,
                endpointMode = nextMode,
                remoteModelName = nextRemoteModel,
                remoteBaseUrl = nextRemoteUrl,
                error = null,
            )
        }
        persist(context)
    }

    fun setEndpointMode(context: Context, mode: EndpointMode) {
        _state.update { it.copy(endpointMode = mode, error = null) }
        persist(context)
    }

    fun updateRemoteEndpoint(
        context: Context,
        baseUrl: String,
        modelName: String,
        apiKey: String,
        reasoningEffort: String,
    ) {
        _state.update {
            it.copy(
                remoteBaseUrl = baseUrl.trim(),
                remoteModelName = modelName.trim(),
                remoteApiKey = apiKey.trim(),
                reasoningEffort = reasoningEffort,
                error = null,
            )
        }
        persist(context)
    }

    fun updateLocalUrl(context: Context, url: String) {
        _state.update { it.copy(localBaseUrl = url.trim(), error = null) }
        persist(context)
    }

    fun updateGpuConfig(context: Context, config: GpuRuntimeConfig) {
        _state.update { it.copy(gpuConfig = config, error = null) }
        persist(context)
    }

    fun applyPreset(context: Context, preset: GpuPreset) {
        val hw = GpuOptimizer.detectHardware(context)
        val cfg = GpuOptimizer.presetConfig(preset, hw)
        updateGpuConfig(context, cfg)
        if (preset == GpuPreset.REMOTE_GLIMMER) {
            setEndpointMode(context, EndpointMode.REMOTE_LAN)
        }
    }

    fun startDownload(context: Context, model: LlmModel) {
        val url = model.downloadUrl ?: return
        if (_state.value.download != null) return
        val appCtx = context.applicationContext
        val dest = modelFile(appCtx, model)
        val part = File(dest.parentFile, "${dest.name}.part")

        _state.update {
            it.copy(download = DownloadState(model.id, 0L, model.sizeMb * 1024L * 1024L), error = null, statusNote = null)
        }
        downloadJob = scope.launch {
            try {
                val conn = URL(url).openConnection() as HttpURLConnection
                conn.instanceFollowRedirects = true
                conn.connectTimeout = 15_000
                conn.readTimeout = 30_000
                try {
                    val code = conn.responseCode
                    if (code !in 200..299) throw IOException("Download failed (HTTP $code)")
                    val total = conn.contentLengthLong.takeIf { it > 0 } ?: (model.sizeMb * 1024L * 1024L)
                    var done = 0L
                    var lastEmit = 0L
                    conn.inputStream.use { input ->
                        FileOutputStream(part).use { output ->
                            val buf = ByteArray(128 * 1024)
                            while (true) {
                                val n = input.read(buf)
                                if (n < 0) break
                                output.write(buf, 0, n)
                                done += n
                                val now = System.currentTimeMillis()
                                if (now - lastEmit > 150) {
                                    lastEmit = now
                                    _state.update { it.copy(download = DownloadState(model.id, done, total)) }
                                }
                            }
                        }
                    }
                    if (!part.renameTo(dest)) {
                        part.copyTo(dest, overwrite = true)
                        part.delete()
                    }
                    _state.update {
                        it.copy(
                            installedIds = it.installedIds + model.id,
                            activeModelId = model.id,
                            endpointMode = EndpointMode.LOCAL_PHONE,
                            download = null,
                            statusNote = "${model.name} downloaded and ready",
                        )
                    }
                    persist(appCtx)
                } finally {
                    conn.disconnect()
                }
            } catch (_: CancellationException) {
                part.delete()
                _state.update { it.copy(download = null, statusNote = "Download cancelled") }
            } catch (e: IOException) {
                part.delete()
                _state.update { it.copy(download = null, error = e.message ?: "Download failed") }
            } finally {
                downloadJob = null
            }
        }
    }

    fun cancelDownload() {
        downloadJob?.cancel()
    }

    fun deleteModel(context: Context, model: LlmModel) {
        modelFile(context, model).delete()
        _state.update {
            it.copy(
                installedIds = it.installedIds - model.id,
                statusNote = "${model.name} deleted",
            )
        }
    }

    /** Export a tuned launch script into `~/Files/llm/start-llm.sh` for use inside Terminal. */
    fun exportLaunchScript(context: Context): File {
        val hw = GpuOptimizer.detectHardware(context)
        val st = _state.value
        val model = st.activeModel
        val modelPath = if (model.isRemoteOnly) {
            "~/Files/llm/<model>.gguf"
        } else {
            modelFile(context, model).absolutePath
        }
        val envLines = st.gpuConfig.vulkanEnvVars(hw).entries.joinToString("\n") { (k, v) -> "export $k=$v" }
        val cmd = st.gpuConfig.commandPreview(modelPath)
        val script = buildString {
            appendLine("#!/bin/sh")
            appendLine("# Generated by wlinux AI (${st.gpuConfig.preset.label})")
            appendLine("# Device: ${hw.socName} | ${hw.totalRamMb} MB RAM | Vulkan: ${hw.vulkanVersion}")
            if (envLines.isNotBlank()) appendLine(envLines)
            appendLine("exec $cmd")
        }
        val dir = File(Rootfs.home(context), "llm").apply { mkdirs() }
        return File(dir, "start-llm.sh").apply {
            writeText(script)
            setExecutable(true, false)
        }
    }

    private fun persist(context: Context) {
        val s = _state.value
        val g = s.gpuConfig
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString("activeModelId", s.activeModelId)
            .putString("endpointMode", s.endpointMode.name)
            .putString("localBaseUrl", s.localBaseUrl)
            .putString("remoteBaseUrl", s.remoteBaseUrl)
            .putString("remoteModelName", s.remoteModelName)
            .putString("remoteApiKey", s.remoteApiKey)
            .putString("reasoningEffort", s.reasoningEffort)
            .putString("gpuPreset", g.preset.name)
            .putBoolean("useGpu", g.useGpu)
            .putInt("gpuLayers", g.gpuLayers)
            .putInt("threads", g.threads)
            .putInt("contextSize", g.contextSize)
            .putInt("batchSize", g.batchSize)
            .putInt("ubatchSize", g.ubatchSize)
            .putBoolean("flashAttn", g.flashAttention)
            .putBoolean("mmap", g.mmap)
            .putBoolean("mlock", g.mlock)
            .putString("kvKey", g.kvKeyType.name)
            .putString("kvVal", g.kvValueType.name)
            .putBoolean("lowPower", g.lowPower)
            .apply()
    }
}

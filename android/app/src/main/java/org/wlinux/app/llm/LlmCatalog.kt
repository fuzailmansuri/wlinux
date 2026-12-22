package org.wlinux.app.llm

/** Runtime placement for a model relative to the phone's RAM budget. */
enum class ModelTier {
    /** Comfortable inside an 8 GB phone's ~4–5 GB app RAM envelope. */
    PHONE_8GB,
    /** Possible on 12 GB phones or tight 8 GB setups with q4 KV cache + small context. */
    PHONE_TIGHT,
    /** Too large for phone RAM; connect over LAN/Wi-Fi to a PC, Mac or server. */
    REMOTE_ONLY,
}

/** Supported OpenAI-compatible inference backends. */
enum class BackendKind(val label: String, val defaultPort: Int) {
    LLAMA_CPP("llama.cpp server", 8080),
    OLLAMA("Ollama", 11434),
    MUSE_INFERENCE("muse-inference", 8000),
}

/** Where a model entry came from. */
enum class ModelSource {
    BUILTIN,
    LOCAL_FILE,
    REMOTE_DISCOVERED,
    CUSTOM_URL,
}

/** An installable GGUF model or remote endpoint profile. */
data class LlmModel(
    val id: String,
    val name: String,
    val family: String,
    val params: String,
    val quant: String,
    val sizeMb: Int,
    val ramNeededMb: Int,
    val contextMax: Int,
    val tier: ModelTier,
    val tags: List<String>,
    val summary: String,
    val downloadUrl: String?,
    val fileName: String,
    val backendHint: BackendKind = BackendKind.LLAMA_CPP,
    val supportsReasoningEffort: Boolean = false,
    val source: ModelSource = ModelSource.BUILTIN,
    val localPath: String? = null,
) {
    val isRemoteOnly: Boolean get() = tier == ModelTier.REMOTE_ONLY
    val sizeLabel: String
        get() = if (sizeMb <= 0) "Dynamic" else if (sizeMb < 1024) "$sizeMb MB" else "%.1f GB".format(sizeMb / 1024.0)
}

/** Curated catalog tuned for 8 GB Android devices (e.g. Nothing Phone 3a) and remote Muse Glimmer 1.5. */
object LlmCatalog {
    const val DEFAULT_LOCAL_MODEL_ID = "qwen2.5-1.5b-q4km"
    const val MUSE_GLIMMER_MODEL_ID = "muse-glimmer-1.5-30b-q4"

    val models: List<LlmModel> = listOf(
        LlmModel(
            id = "qwen2.5-1.5b-q4km",
            name = "Qwen 2.5 1.5B Instruct",
            family = "Qwen",
            params = "1.5B",
            quant = "Q4_K_M",
            sizeMb = 1120,
            ramNeededMb = 2100,
            contextMax = 32768,
            tier = ModelTier.PHONE_8GB,
            tags = listOf("Fast", "8 GB Safe", "Linux"),
            summary = "Best all-round default for Snapdragon 7s Gen 3 with 8 GB RAM.",
            downloadUrl = "https://huggingface.co/Qwen/Qwen2.5-1.5B-Instruct-GGUF/resolve/main/qwen2.5-1.5b-instruct-q4_k_m.gguf",
            fileName = "qwen2.5-1.5b-instruct-q4_k_m.gguf",
        ),
        LlmModel(
            id = "qwen2.5-coder-1.5b-q4km",
            name = "Qwen 2.5 Coder 1.5B",
            family = "Qwen Coder",
            params = "1.5B",
            quant = "Q4_K_M",
            sizeMb = 1120,
            ramNeededMb = 2100,
            contextMax = 32768,
            tier = ModelTier.PHONE_8GB,
            tags = listOf("Code", "Scripts", "8 GB Safe"),
            summary = "Tuned for shell scripts, Python audits and spotting bugs offline.",
            downloadUrl = "https://huggingface.co/Qwen/Qwen2.5-Coder-1.5B-Instruct-GGUF/resolve/main/qwen2.5-coder-1.5b-instruct-q4_k_m.gguf",
            fileName = "qwen2.5-coder-1.5b-instruct-q4_k_m.gguf",
        ),
        LlmModel(
            id = "deepseek-r1-qwen-1.5b-q4km",
            name = "DeepSeek-R1 Distill 1.5B",
            family = "DeepSeek",
            params = "1.5B",
            quant = "Q4_K_M",
            sizeMb = 1120,
            ramNeededMb = 2300,
            contextMax = 32768,
            tier = ModelTier.PHONE_8GB,
            tags = listOf("Reasoning", "8 GB Safe", "Security"),
            summary = "Step-by-step reasoning for log triage, CVE concepts and hardening.",
            downloadUrl = "https://huggingface.co/bartowski/DeepSeek-R1-Distill-Qwen-1.5B-GGUF/resolve/main/DeepSeek-R1-Distill-Qwen-1.5B-Q4_K_M.gguf",
            fileName = "DeepSeek-R1-Distill-Qwen-1.5B-Q4_K_M.gguf",
        ),
        LlmModel(
            id = "llama-3.2-3b-q4km",
            name = "Llama 3.2 3B Instruct",
            family = "Llama",
            params = "3B",
            quant = "Q4_K_M",
            sizeMb = 2020,
            ramNeededMb = 3400,
            contextMax = 16384,
            tier = ModelTier.PHONE_8GB,
            tags = listOf("Balanced", "8 GB Safe", "GPU Tuned"),
            summary = "Stronger instruction following; pair with q4 KV cache and 2K context.",
            downloadUrl = "https://huggingface.co/bartowski/Llama-3.2-3B-Instruct-GGUF/resolve/main/Llama-3.2-3B-Instruct-Q4_K_M.gguf",
            fileName = "Llama-3.2-3B-Instruct-Q4_K_M.gguf",
        ),
        LlmModel(
            id = "qwen2.5-3b-q4km",
            name = "Qwen 2.5 3B Instruct",
            family = "Qwen",
            params = "3B",
            quant = "Q4_K_M",
            sizeMb = 2100,
            ramNeededMb = 3500,
            contextMax = 32768,
            tier = ModelTier.PHONE_8GB,
            tags = listOf("Quality", "Cyber", "GPU Tuned"),
            summary = "Great local cybersecurity helper on 8 GB RAM with mmap + flash-attn.",
            downloadUrl = "https://huggingface.co/Qwen/Qwen2.5-3B-Instruct-GGUF/resolve/main/qwen2.5-3b-instruct-q4_k_m.gguf",
            fileName = "qwen2.5-3b-instruct-q4_k_m.gguf",
        ),
        LlmModel(
            id = "qwen2.5-coder-3b-q4km",
            name = "Qwen 2.5 Coder 3B",
            family = "Qwen Coder",
            params = "3B",
            quant = "Q4_K_M",
            sizeMb = 2100,
            ramNeededMb = 3500,
            contextMax = 32768,
            tier = ModelTier.PHONE_8GB,
            tags = listOf("Code Audit", "8 GB Safe"),
            summary = "Strong offline script review and defensive patch suggestions.",
            downloadUrl = "https://huggingface.co/Qwen/Qwen2.5-Coder-3B-Instruct-GGUF/resolve/main/qwen2.5-coder-3b-instruct-q4_k_m.gguf",
            fileName = "qwen2.5-coder-3b-instruct-q4_k_m.gguf",
        ),
        LlmModel(
            id = "qwen2.5-7b-iq4xs",
            name = "Qwen 2.5 7B (IQ4_XS)",
            family = "Qwen",
            params = "7B",
            quant = "IQ4_XS",
            sizeMb = 4250,
            ramNeededMb = 5600,
            contextMax = 32768,
            tier = ModelTier.PHONE_TIGHT,
            tags = listOf("Tight on 8 GB", "12 GB Rec"),
            summary = "Very tight on 8 GB RAM; keep background apps closed and context at 1024.",
            downloadUrl = "https://huggingface.co/bartowski/Qwen2.5-7B-Instruct-GGUF/resolve/main/Qwen2.5-7B-Instruct-IQ4_XS.gguf",
            fileName = "Qwen2.5-7B-Instruct-IQ4_XS.gguf",
        ),
        LlmModel(
            id = MUSE_GLIMMER_MODEL_ID,
            name = "Meta Muse Glimmer 1.5 (30B)",
            family = "Meta Muse",
            params = "30B",
            quant = "UD-Q4_K_XL",
            sizeMb = 16077,
            ramNeededMb = 23500,
            contextMax = 1048576,
            tier = ModelTier.REMOTE_ONLY,
            tags = listOf("Agentic", "1M Context", "LAN / Remote"),
            summary = "Meta's 30B agentic coding & security model. Run on a PC/GPU via muse-inference, llama.cpp or Ollama and connect from your phone.",
            downloadUrl = null,
            fileName = "meta-models/Muse-Glimmer-1.5-30B-GGUF",
            backendHint = BackendKind.MUSE_INFERENCE,
            supportsReasoningEffort = true,
        ),
        LlmModel(
            id = "muse-glimmer-1.5-30b-ollama",
            name = "Meta Muse Glimmer 1.5 (Ollama)",
            family = "Meta Muse",
            params = "30B",
            quant = "Q4 / NVFP4",
            sizeMb = 16077,
            ramNeededMb = 23500,
            contextMax = 1048576,
            tier = ModelTier.REMOTE_ONLY,
            tags = listOf("DFlash-2", "Ollama", "LAN / Remote"),
            summary = "Connect to a home PC running Ollama with Muse Glimmer 1.5 and speculative DFlash-2 decoding.",
            downloadUrl = null,
            fileName = "muse-glimmer:1.5",
            backendHint = BackendKind.OLLAMA,
            supportsReasoningEffort = true,
        ),
    )

    fun byId(id: String): LlmModel? = models.find { it.id == id }
    fun localModels(): List<LlmModel> = models.filter { !it.isRemoteOnly }
    fun remoteModels(): List<LlmModel> = models.filter { it.isRemoteOnly }

    /** Infer quant label from a GGUF filename (e.g. `Q4_K_M`, `IQ4_XS`). */
    private fun inferQuant(fileName: String): String {
        val match = Regex("""(?i)(I?Q[0-9]_[A-Z0-9_]+|F16|BF16|NVFP4|INT4)""").find(fileName)
        return match?.value?.uppercase() ?: "GGUF"
    }

    /** Classify a model size against the phone's safe RAM budget. */
    fun inferTier(sizeMb: Int, safeBudgetMb: Int): ModelTier {
        val estRam = (sizeMb * 1.35 + 650).toInt()
        return when {
            estRam <= safeBudgetMb -> ModelTier.PHONE_8GB
            estRam <= (safeBudgetMb * 1.45).toInt() -> ModelTier.PHONE_TIGHT
            else -> ModelTier.REMOTE_ONLY
        }
    }

    /** Build a dynamic entry from a `.gguf` file discovered on disk. */
    fun fromLocalFile(file: java.io.File, safeBudgetMb: Int): LlmModel {
        val sizeMb = (file.length() / (1024L * 1024L)).toInt().coerceAtLeast(1)
        val estRamMb = (sizeMb * 1.35 + 650).toInt()
        val quant = inferQuant(file.name)
        val cleanName = file.name.removeSuffix(".gguf").replace('-', ' ').replace('_', ' ')
        return LlmModel(
            id = "local:${file.name}",
            name = cleanName,
            family = "Local GGUF",
            params = quant,
            quant = quant,
            sizeMb = sizeMb,
            ramNeededMb = estRamMb,
            contextMax = 8192,
            tier = inferTier(sizeMb, safeBudgetMb),
            tags = listOf("Local file", quant),
            summary = "Auto-discovered from ${file.parentFile?.name ?: "storage"}/${file.name}.",
            downloadUrl = null,
            fileName = file.name,
            source = ModelSource.LOCAL_FILE,
            localPath = file.absolutePath,
        )
    }

    /** Build a dynamic entry from a model ID returned by `/v1/models`. */
    fun fromRemoteId(modelId: String): LlmModel {
        val isGlimmer = modelId.contains("glimmer", ignoreCase = true)
        return LlmModel(
            id = "remote:$modelId",
            name = modelId.substringAfterLast('/'),
            family = if (isGlimmer) "Meta Muse" else "Remote API",
            params = if (isGlimmer) "30B" else "Dynamic",
            quant = if (isGlimmer) "Q4" else "Server",
            sizeMb = 0,
            ramNeededMb = 0,
            contextMax = if (isGlimmer) 1048576 else 32768,
            tier = ModelTier.REMOTE_ONLY,
            tags = buildList {
                add("Discovered")
                if (isGlimmer) add("Agentic")
            },
            summary = "Dynamically loaded from server /v1/models ($modelId).",
            downloadUrl = null,
            fileName = modelId,
            backendHint = if (modelId.contains(':')) BackendKind.OLLAMA else BackendKind.LLAMA_CPP,
            supportsReasoningEffort = isGlimmer,
            source = ModelSource.REMOTE_DISCOVERED,
        )
    }

    /** Build a dynamic downloadable model entry from a user-supplied URL. */
    fun fromCustomUrl(name: String, url: String, sizeMb: Int = 0): LlmModel {
        val fileName = url.substringBefore('?').substringAfterLast('/').ifBlank { "custom-model.gguf" }
            .let { if (it.endsWith(".gguf", ignoreCase = true)) it else "$it.gguf" }
        val quant = inferQuant(fileName)
        return LlmModel(
            id = "custom:${fileName.lowercase()}",
            name = name.trim().ifBlank { fileName.removeSuffix(".gguf") },
            family = "Custom",
            params = quant,
            quant = quant,
            sizeMb = sizeMb.coerceAtLeast(0),
            ramNeededMb = if (sizeMb > 0) (sizeMb * 1.35 + 650).toInt() else 2500,
            contextMax = 8192,
            tier = if (sizeMb > 4500) ModelTier.PHONE_TIGHT else ModelTier.PHONE_8GB,
            tags = listOf("Custom URL", quant),
            summary = "Added dynamically from $url",
            downloadUrl = url.trim(),
            fileName = fileName,
            source = ModelSource.CUSTOM_URL,
        )
    }

    /** Parse a JSON array of custom models fetched from a remote catalog URL. */
    fun parseCatalogJson(json: String): List<LlmModel> {
        val arr = org.json.JSONArray(json)
        return buildList {
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                val url = o.optString("downloadUrl").ifBlank { o.optString("url") }
                val name = o.optString("name").ifBlank { o.optString("id") }
                if (url.isBlank() || name.isBlank()) continue
                add(fromCustomUrl(name = name, url = url, sizeMb = o.optInt("sizeMb", 0)))
            }
        }
    }
}

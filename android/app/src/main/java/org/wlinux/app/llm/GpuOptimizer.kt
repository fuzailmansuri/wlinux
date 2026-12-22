package org.wlinux.app.llm

import android.app.ActivityManager
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build

/** KV-cache quantization format for cutting RAM usage on 8 GB phones. */
enum class KvCacheType(val flag: String, val label: String) {
    F16("f16", "FP16 (Highest quality)"),
    Q8_0("q8_0", "Q8_0 (Balanced)"),
    Q4_0("q4_0", "Q4_0 (Lowest RAM)"),
}

/** Tuning presets for local inference and remote Muse Glimmer 1.5. */
enum class GpuPreset(val label: String, val summary: String) {
    BALANCED_8GB("8 GB Balanced", "mmap + Q8/Q4 KV cache + flash-attn + 2K context"),
    MAX_SPEED_8GB("8 GB Max Speed", "High Vulkan offload + Q4 KV cache + compact batch"),
    BATTERY_CPU("Battery Saver", "CPU ARM dotprod threads only, minimal heat"),
    REMOTE_GLIMMER("Remote Glimmer", "Offload 30B Muse Glimmer 1.5 to PC/LAN server"),
}

/** Detected hardware facts used to tune GPU and memory flags. */
data class DeviceHardware(
    val totalRamMb: Int,
    val availableRamMb: Int,
    val cpuCores: Int,
    val abi: String,
    val socName: String,
    val hasVulkan: Boolean,
    val vulkanVersion: String,
    val isAdreno: Boolean,
    val hasArmDotProdHint: Boolean,
) {
    /** Conservative RAM budget left after Android OS and UI overhead. */
    val safeModelBudgetMb: Int
        get() = ((totalRamMb - 3400).coerceAtLeast(1500) * 0.85).toInt()
}

/** Runtime flags passed to llama-server / llama-cli on device. */
data class GpuRuntimeConfig(
    val preset: GpuPreset = GpuPreset.BALANCED_8GB,
    val useGpu: Boolean = true,
    val gpuLayers: Int = 20,
    val threads: Int = 4,
    val contextSize: Int = 2048,
    val batchSize: Int = 256,
    val ubatchSize: Int = 128,
    val flashAttention: Boolean = true,
    val mmap: Boolean = true,
    val mlock: Boolean = false,
    val kvKeyType: KvCacheType = KvCacheType.Q8_0,
    val kvValueType: KvCacheType = KvCacheType.Q4_0,
    val lowPower: Boolean = false,
) {
    /** Build optimized llama-server CLI arguments for the selected model path. */
    fun toLlamaServerArgs(modelPath: String, host: String = "127.0.0.1", port: Int = 8080): List<String> = buildList {
        add("llama-server")
        addAll(listOf("-m", modelPath))
        addAll(listOf("--host", host, "--port", port.toString()))
        addAll(listOf("-c", contextSize.toString()))
        addAll(listOf("-t", threads.toString()))
        addAll(listOf("-b", batchSize.toString(), "-ub", ubatchSize.toString()))
        addAll(listOf("-ngl", if (useGpu) gpuLayers.toString() else "0"))
        if (flashAttention) add("-fa")
        if (mmap) add("--mmap") else add("--no-mmap")
        if (mlock) add("--mlock")
        addAll(listOf("-ctk", kvKeyType.flag, "-ctv", kvValueType.flag))
        if (lowPower) addAll(listOf("--temp", "0.5", "--prio", "0"))
    }

    /** Shell-ready command preview for copying into Terminal. */
    fun commandPreview(modelPath: String): String =
        toLlamaServerArgs(modelPath).joinToString(" ") { arg ->
            if (' ' in arg) "\"$arg\"" else arg
        }

    /** Environment variables to improve Adreno/Vulkan shader & allocator behavior. */
    fun vulkanEnvVars(hw: DeviceHardware): Map<String, String> = buildMap {
        if (useGpu && hw.hasVulkan) {
            put("GGML_VK_VISIBLE_DEVICES", "0")
            put("GGML_VK_FORCE_MAX_ALLOCATION_SIZE", "2147483648")
            if (hw.isAdreno) {
                // Keep allocations compact on mobile unified memory (Adreno + LPDDR4X).
                put("GGML_VK_DISABLE_F16", "0")
            }
        }
    }

    /** Rough RAM estimate for the model + KV cache + compute buffers in MB. */
    fun estimateRamMb(model: LlmModel): Int {
        val kvBytesPerToken = when {
            kvKeyType == KvCacheType.F16 && kvValueType == KvCacheType.F16 -> 128
            kvKeyType == KvCacheType.Q8_0 && kvValueType == KvCacheType.Q8_0 -> 72
            else -> 56
        }
        val kvMb = ((contextSize.toLong() * kvBytesPerToken) / 1024L).toInt().coerceAtLeast(64)
        val scratchMb = if (useGpu) 384 else 220
        val weightOverhead = if (mmap) (model.sizeMb * 0.92).toInt() else (model.sizeMb * 1.15).toInt()
        return weightOverhead + kvMb + scratchMb
    }
}

object GpuOptimizer {
    fun detectHardware(context: Context): DeviceHardware {
        val am = context.getSystemService(Context.ACTIVITY_SERVICE) as ActivityManager
        val info = ActivityManager.MemoryInfo()
        am.getMemoryInfo(info)
        val totalMb = (info.totalMem / (1024L * 1024L)).toInt()
        val availMb = (info.availMem / (1024L * 1024L)).toInt()
        val pm = context.packageManager
        val hasVulkan = pm.hasSystemFeature(PackageManager.FEATURE_VULKAN_HARDWARE_VERSION)
        val vulkanRaw = if (hasVulkan && Build.VERSION.SDK_INT >= 24) {
            pm.systemAvailableFeatures
                .firstOrNull { it.name == PackageManager.FEATURE_VULKAN_HARDWARE_VERSION }
                ?.version ?: 0
        } else 0
        val vulkanVer = if (vulkanRaw != 0) {
            val major = (vulkanRaw ushr 22) and 0x3FF
            val minor = (vulkanRaw ushr 12) and 0x3FF
            "$major.$minor"
        } else if (hasVulkan) "1.x" else "None"

        val soc = buildString {
            if (Build.VERSION.SDK_INT >= 31) append(Build.SOC_MODEL)
            if (isEmpty() || toString().equals("unknown", true)) {
                clear()
                append(Build.HARDWARE)
            }
        }
        val lowerSoc = "${Build.HARDWARE} ${Build.BOARD} $soc".lowercase()
        val isAdreno = "qcom" in lowerSoc || "sm7" in lowerSoc || "sm8" in lowerSoc || "snapdragon" in lowerSoc || "adreno" in lowerSoc
        val abi = Build.SUPPORTED_ABIS.firstOrNull().orEmpty()
        val hasDotProdHint = abi == "arm64-v8a"

        return DeviceHardware(
            totalRamMb = totalMb,
            availableRamMb = availMb,
            cpuCores = Runtime.getRuntime().availableProcessors(),
            abi = abi,
            socName = soc,
            hasVulkan = hasVulkan,
            vulkanVersion = vulkanVer,
            isAdreno = isAdreno,
            hasArmDotProdHint = hasDotProdHint,
        )
    }

    /** Generate a safe, tuned configuration for the requested preset and device. */
    fun presetConfig(preset: GpuPreset, hw: DeviceHardware): GpuRuntimeConfig {
        val perfThreads = when {
            hw.cpuCores >= 8 -> 4 // Favor Cortex-A720 / big cores on 4+4 SoCs like SD 7s Gen 3
            hw.cpuCores >= 6 -> 4
            else -> (hw.cpuCores - 1).coerceAtLeast(1)
        }
        return when (preset) {
            GpuPreset.BALANCED_8GB -> GpuRuntimeConfig(
                preset = preset,
                useGpu = hw.hasVulkan,
                gpuLayers = if (hw.hasVulkan) 18 else 0,
                threads = perfThreads,
                contextSize = 2048,
                batchSize = 256,
                ubatchSize = 128,
                flashAttention = true,
                mmap = true,
                mlock = false,
                kvKeyType = KvCacheType.Q8_0,
                kvValueType = KvCacheType.Q4_0,
                lowPower = false,
            )
            GpuPreset.MAX_SPEED_8GB -> GpuRuntimeConfig(
                preset = preset,
                useGpu = hw.hasVulkan,
                gpuLayers = if (hw.hasVulkan) 32 else 0,
                threads = perfThreads,
                contextSize = 2048,
                batchSize = 512,
                ubatchSize = 256,
                flashAttention = true,
                mmap = true,
                mlock = false,
                kvKeyType = KvCacheType.Q4_0,
                kvValueType = KvCacheType.Q4_0,
                lowPower = false,
            )
            GpuPreset.BATTERY_CPU -> GpuRuntimeConfig(
                preset = preset,
                useGpu = false,
                gpuLayers = 0,
                threads = (perfThreads - 1).coerceAtLeast(2),
                contextSize = 1536,
                batchSize = 128,
                ubatchSize = 64,
                flashAttention = true,
                mmap = true,
                mlock = false,
                kvKeyType = KvCacheType.Q8_0,
                kvValueType = KvCacheType.Q4_0,
                lowPower = true,
            )
            GpuPreset.REMOTE_GLIMMER -> GpuRuntimeConfig(
                preset = preset,
                useGpu = true,
                gpuLayers = 99,
                threads = perfThreads,
                contextSize = 8192,
                batchSize = 512,
                ubatchSize = 256,
                flashAttention = true,
                mmap = true,
                mlock = false,
                kvKeyType = KvCacheType.Q8_0,
                kvValueType = KvCacheType.Q8_0,
                lowPower = false,
            )
        }
    }
}

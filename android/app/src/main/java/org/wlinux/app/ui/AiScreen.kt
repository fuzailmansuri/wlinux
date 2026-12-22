package org.wlinux.app.ui

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.FilterChip
import androidx.compose.material3.FilterChipDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Slider
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.wlinux.app.R
import org.wlinux.app.llm.BackendKind
import org.wlinux.app.llm.ChatMessage
import org.wlinux.app.llm.CyberExpert
import org.wlinux.app.llm.EndpointHealth
import org.wlinux.app.llm.EndpointMode
import org.wlinux.app.llm.GpuOptimizer
import org.wlinux.app.llm.GpuPreset
import org.wlinux.app.llm.KvCacheType
import org.wlinux.app.llm.LlmCatalog
import org.wlinux.app.llm.LlmClient
import org.wlinux.app.llm.LlmManager
import org.wlinux.app.llm.LlmModel
import org.wlinux.app.llm.LlmState
import org.wlinux.app.llm.ModelSource
import org.wlinux.app.llm.ModelTier
import org.wlinux.app.ui.theme.Wl
import kotlin.math.roundToInt

private enum class AiTab(val label: String) {
    CHAT("Chat"),
    MODELS("Models"),
    GPU("GPU"),
}

@Composable
fun AiScreen(onGo: (String) -> Unit, onTerminal: () -> Unit) {
    val context = LocalContext.current
    LaunchedEffect(Unit) { LlmManager.ensureLoaded(context) }
    val state by LlmManager.state.collectAsState()
    val hw = remember { GpuOptimizer.detectHardware(context) }
    var tab by rememberSaveable { mutableStateOf(AiTab.CHAT) }
    var personaId by rememberSaveable { mutableStateOf(CyberExpert.personas.first().id) }
    val persona = remember(personaId) { CyberExpert.byId(personaId) }
    val messages = remember { mutableStateListOf<ChatMessage>() }
    var busy by remember { mutableStateOf(false) }

    Column(Modifier.fillMaxSize().background(Wl.background).windowInsetsPadding(WindowInsets.safeDrawing)) {
        TabBar("AI Studio", R.drawable.ic_ai) {
            IconButton(onTerminal) { Icon(painterResource(R.drawable.ic_terminal), "Open Terminal") }
        }
        AiTabRow(tab) { tab = it }
        when (tab) {
            AiTab.CHAT -> ChatTab(
                state = state,
                personaId = personaId,
                onPersona = { personaId = it },
                messages = messages,
                busy = busy,
                onSend = { prompt ->
                    if (prompt.isBlank() || busy) return@ChatTab
                    messages += ChatMessage("user", prompt.trim())
                    busy = true
                },
                onClear = { messages.clear() },
                onOpenModels = { tab = AiTab.MODELS },
            )
            AiTab.MODELS -> ModelsTab(state = state, hwSafeMb = hw.safeModelBudgetMb)
            AiTab.GPU -> GpuTab(state = state, hw = hw)
        }
        NavBar(AI, onGo)
    }

    LaunchedEffect(busy) {
        if (!busy) return@LaunchedEffect
        val history = messages.toList()
        val effort = if (state.endpointMode == EndpointMode.REMOTE_LAN && state.activeModel.supportsReasoningEffort) {
            state.reasoningEffort
        } else null
        val reply = withContext(Dispatchers.IO) {
            try {
                Result.success(
                    LlmClient.chat(
                        rawBaseUrl = state.effectiveBaseUrl,
                        modelName = state.effectiveModelName,
                        messages = history,
                        systemPrompt = persona.systemPrompt,
                        reasoningEffort = effort,
                        apiKey = if (state.endpointMode == EndpointMode.REMOTE_LAN) state.remoteApiKey else "",
                    )
                )
            } catch (e: Exception) {
                Result.failure(e)
            }
        }
        reply.fold(
            onSuccess = { text -> messages += ChatMessage("assistant", text.ifBlank { "(empty response)" }) },
            onFailure = { err ->
                messages += ChatMessage(
                    "assistant",
                    "Could not reach ${state.effectiveBaseUrl}: ${err.message}\n\n" +
                        "Tip: For on-device 8 GB mode, start llama-server using the command in the GPU tab. " +
                        "For Meta Muse Glimmer 1.5 (30B), point Remote / LAN in the Models tab to your PC or server.",
                )
            },
        )
        busy = false
    }
}

@Composable
private fun AiTabRow(current: AiTab, onSelect: (AiTab) -> Unit) {
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        AiTab.entries.forEach { item ->
            val selected = item == current
            Box(
                Modifier.weight(1f)
                    .clip(RoundedCornerShape(12.dp))
                    .background(if (selected) Wl.button else Wl.surface)
                    .clickable { onSelect(item) }
                    .padding(vertical = 10.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    item.label,
                    color = if (selected) Color.White else Wl.muted,
                    fontWeight = FontWeight.SemiBold,
                    style = MaterialTheme.typography.bodyMedium,
                )
            }
        }
    }
}

@Composable
private fun ChatTab(
    state: LlmState,
    personaId: String,
    onPersona: (String) -> Unit,
    messages: List<ChatMessage>,
    busy: Boolean,
    onSend: (String) -> Unit,
    onClear: () -> Unit,
    onOpenModels: () -> Unit,
) {
    val context = LocalContext.current
    val persona = CyberExpert.byId(personaId)
    var draft by rememberSaveable { mutableStateOf("") }
    val listState = rememberLazyListState()
    LaunchedEffect(messages.size, busy) {
        if (messages.isNotEmpty()) listState.animateScrollToItem(messages.size - 1)
    }

    Column(Modifier.fillMaxSize()) {
        // Active model & mode pill
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 6.dp)
                .clip(RoundedCornerShape(12.dp)).background(Wl.surface)
                .clickable(onClick = onOpenModels)
                .padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Icon(painterResource(R.drawable.ic_shield), null, Modifier.size(18.dp), tint = Wl.accent)
            Column(Modifier.weight(1f).padding(horizontal = 10.dp)) {
                Text(
                    state.activeModel.name,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    fontWeight = FontWeight.SemiBold,
                    style = MaterialTheme.typography.bodySmall,
                )
                Text(
                    "${state.endpointMode.label} · ${state.gpuConfig.preset.label} · ${persona.title}",
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    color = Wl.muted,
                    style = MaterialTheme.typography.labelSmall,
                )
            }
            if (messages.isNotEmpty()) {
                IconButton(onClear, Modifier.size(28.dp)) {
                    Icon(painterResource(R.drawable.ic_delete), "Clear chat", Modifier.size(18.dp), tint = Wl.muted)
                }
            }
        }

        // Cybersecurity persona chips
        Row(
            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            CyberExpert.personas.forEach { p ->
                FilterChip(
                    selected = p.id == personaId,
                    onClick = { onPersona(p.id) },
                    label = { Text(p.shortLabel) },
                    colors = FilterChipDefaults.filterChipColors(
                        selectedContainerColor = Wl.surface2,
                        selectedLabelColor = Wl.accent,
                    ),
                )
            }
        }

        // Messages or quick prompts
        LazyColumn(
            Modifier.weight(1f).fillMaxWidth().padding(horizontal = 12.dp),
            state = listState,
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            if (messages.isEmpty()) {
                item {
                    Spacer(Modifier.height(8.dp))
                    Text(
                        persona.title,
                        style = MaterialTheme.typography.titleMedium,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Text(
                        persona.summary,
                        color = Wl.muted,
                        style = MaterialTheme.typography.bodySmall,
                        modifier = Modifier.padding(top = 2.dp, bottom = 12.dp),
                    )
                }
                items(persona.quickPrompts) { prompt ->
                    Row(
                        Modifier.fillMaxWidth().clip(RoundedCornerShape(12.dp)).background(Wl.surface)
                            .clickable { onSend(prompt) }
                            .padding(horizontal = 14.dp, vertical = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(prompt, Modifier.weight(1f), style = MaterialTheme.typography.bodySmall)
                        Icon(painterResource(R.drawable.ic_more_right), null, Modifier.size(16.dp), tint = Wl.muted)
                    }
                }
            } else {
                items(messages) { msg ->
                    val isUser = msg.role == "user"
                    Row(
                        Modifier.fillMaxWidth(),
                        horizontalArrangement = if (isUser) Arrangement.End else Arrangement.Start,
                    ) {
                        Column(
                            Modifier.fillMaxWidth(0.9f)
                                .clip(RoundedCornerShape(14.dp))
                                .background(if (isUser) Wl.button else Wl.surface)
                                .padding(horizontal = 12.dp, vertical = 10.dp),
                        ) {
                            Text(
                                msg.content,
                                color = if (isUser) Color.White else Wl.text,
                                style = MaterialTheme.typography.bodyMedium,
                            )
                            if (!isUser) {
                                Row(Modifier.fillMaxWidth().padding(top = 4.dp), horizontalArrangement = Arrangement.End) {
                                    TextButton(
                                        onClick = {
                                            context.getSystemService(ClipboardManager::class.java)
                                                .setPrimaryClip(ClipData.newPlainText("wlinux AI", msg.content))
                                            context.toast("Copied")
                                        },
                                    ) {
                                        Text("Copy", style = MaterialTheme.typography.labelSmall, color = Wl.accent)
                                    }
                                }
                            }
                        }
                    }
                }
                if (busy) {
                    item {
                        Row(Modifier.padding(vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                            CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp, color = Wl.accent)
                            Text("Thinking…", Modifier.padding(start = 10.dp), color = Wl.muted, style = MaterialTheme.typography.bodySmall)
                        }
                    }
                }
            }
            item { Spacer(Modifier.height(8.dp)) }
        }

        // Composer bar
        Row(
            Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            OutlinedTextField(
                value = draft,
                onValueChange = { draft = it },
                modifier = Modifier.weight(1f),
                placeholder = { Text("Ask ${persona.shortLabel}…") },
                maxLines = 4,
                shape = RoundedCornerShape(16.dp),
                colors = OutlinedTextFieldDefaults.colors(
                    focusedContainerColor = Wl.surface,
                    unfocusedContainerColor = Wl.surface,
                    unfocusedBorderColor = Wl.outline,
                ),
            )
            Button(
                onClick = {
                    val text = draft
                    draft = ""
                    onSend(text)
                },
                enabled = !busy && draft.isNotBlank(),
                shape = CircleShape,
                colors = ButtonDefaults.buttonColors(containerColor = Wl.button, contentColor = Color.White),
            ) {
                Text("Send")
            }
        }
    }
}

@Composable
private fun ModelsTab(state: LlmState, hwSafeMb: Int) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var remoteUrl by rememberSaveable(state.remoteBaseUrl) { mutableStateOf(state.remoteBaseUrl) }
    var remoteModel by rememberSaveable(state.remoteModelName) { mutableStateOf(state.remoteModelName) }
    var remoteKey by rememberSaveable(state.remoteApiKey) { mutableStateOf(state.remoteApiKey) }
    var effort by rememberSaveable(state.reasoningEffort) { mutableStateOf(state.reasoningEffort) }
    var localUrl by rememberSaveable(state.localBaseUrl) { mutableStateOf(state.localBaseUrl) }
    var health by remember { mutableStateOf<EndpointHealth?>(null) }
    var testing by remember { mutableStateOf(false) }

    var customName by rememberSaveable { mutableStateOf("") }
    var customUrl by rememberSaveable { mutableStateOf("") }
    var catalogUrl by rememberSaveable { mutableStateOf("") }

    LaunchedEffect(Unit) { LlmManager.refreshLocalScan(context) }

    LazyColumn(Modifier.fillMaxSize()) {
        item {
            Section("Endpoint mode") {
                Row(
                    Modifier.cardRow().padding(12.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    EndpointMode.entries.forEach { mode ->
                        val active = state.endpointMode == mode
                        FilterChip(
                            selected = active,
                            onClick = { LlmManager.setEndpointMode(context, mode) },
                            label = { Text(mode.label) },
                            colors = FilterChipDefaults.filterChipColors(
                                selectedContainerColor = Wl.surface2,
                                selectedLabelColor = Wl.accent,
                            ),
                        )
                    }
                    Spacer(Modifier.weight(1f))
                    IconButton(
                        enabled = !state.refreshing,
                        onClick = { LlmManager.refreshModels(context) },
                    ) {
                        if (state.refreshing) {
                            CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp, color = Wl.accent)
                        } else {
                            Icon(painterResource(R.drawable.ic_refresh), "Refresh models", tint = Wl.accent)
                        }
                    }
                }
            }
        }

        if (state.error != null || state.statusNote != null) {
            item {
                Text(
                    state.error ?: state.statusNote.orEmpty(),
                    Modifier.padding(horizontal = 20.dp, vertical = 8.dp),
                    color = if (state.error != null) Wl.danger else Wl.ok,
                    style = MaterialTheme.typography.bodySmall,
                )
            }
        }

        item {
            Section("On-device GGUF models (8 GB phone budget: ~${hwSafeMb} MB)") {
                state.localModelsList.forEach { model ->
                    ModelRow(model, state, context)
                }
            }
        }

        item {
            Section("Load custom model or JSON catalog") {
                Column(Modifier.cardRow().padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        "Add any direct .gguf URL, drop .gguf files into ~/Files/llm/, or import a remote JSON catalog array.",
                        color = Wl.muted,
                        style = MaterialTheme.typography.bodySmall,
                    )
                    OutlinedTextField(
                        customName, { customName = it }, Modifier.fillMaxWidth(),
                        label = { Text("Model name") }, singleLine = true,
                    )
                    OutlinedTextField(
                        customUrl, { customUrl = it }, Modifier.fillMaxWidth(),
                        label = { Text("Direct .gguf URL") }, singleLine = true,
                    )
                    FilledTonalButton(
                        enabled = customUrl.isNotBlank(),
                        onClick = {
                            LlmManager.addCustomModel(context, customName, customUrl)
                            customName = ""
                            customUrl = ""
                        },
                    ) { Text("Add model") }
                    OutlinedTextField(
                        catalogUrl, { catalogUrl = it }, Modifier.fillMaxWidth(),
                        label = { Text("Remote catalog JSON URL") }, singleLine = true,
                    )
                    FilledTonalButton(
                        enabled = catalogUrl.isNotBlank() && !state.refreshing,
                        onClick = {
                            LlmManager.importCatalogUrl(context, catalogUrl)
                            catalogUrl = ""
                        },
                    ) { Text("Import catalog") }
                }
            }
        }

        item {
            Section("Meta Muse Glimmer 1.5 & discovered remote models") {
                state.remoteModelsList.forEach { model ->
                    ModelRow(model, state, context)
                }
                Column(Modifier.cardRow().padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        "Muse Glimmer 1.5 is 30B (~15.7 GB Q4) and needs 18–24 GB RAM/VRAM, so run it on a PC/Mac/server and connect over Wi-Fi/LAN.",
                        color = Wl.muted,
                        style = MaterialTheme.typography.bodySmall,
                    )
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        BackendKind.entries.forEach { kind ->
                            FilterChip(
                                selected = remoteUrl.contains(":${kind.defaultPort}"),
                                onClick = {
                                    remoteUrl = "http://192.168.1.100:${kind.defaultPort}"
                                    if (kind == BackendKind.OLLAMA) remoteModel = "muse-glimmer:1.5"
                                    else remoteModel = "meta-models/Muse-Glimmer-1.5-30B-GGUF"
                                },
                                label = { Text(kind.label, style = MaterialTheme.typography.labelSmall) },
                            )
                        }
                    }
                    OutlinedTextField(
                        remoteUrl, { remoteUrl = it }, Modifier.fillMaxWidth(),
                        label = { Text("Remote URL") }, singleLine = true,
                    )
                    OutlinedTextField(
                        remoteModel, { remoteModel = it }, Modifier.fillMaxWidth(),
                        label = { Text("Model ID") }, singleLine = true,
                    )
                    OutlinedTextField(
                        remoteKey, { remoteKey = it }, Modifier.fillMaxWidth(),
                        label = { Text("API key (optional)") }, singleLine = true,
                    )
                    Text("Reasoning effort (Muse Glimmer 1.5)", style = MaterialTheme.typography.labelSmall, color = Wl.muted)
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        listOf("low", "medium", "high", "xhigh").forEach { level ->
                            FilterChip(
                                selected = effort == level,
                                onClick = { effort = level },
                                label = { Text(level) },
                            )
                        }
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Button(
                            onClick = {
                                LlmManager.updateRemoteEndpoint(context, remoteUrl, remoteModel, remoteKey, effort)
                                LlmManager.setEndpointMode(context, EndpointMode.REMOTE_LAN)
                                context.toast("Remote endpoint saved")
                            },
                            colors = ButtonDefaults.buttonColors(containerColor = Wl.button, contentColor = Color.White),
                        ) { Text("Save") }
                        FilledTonalButton(
                            enabled = !testing,
                            onClick = {
                                testing = true
                                health = null
                                scope.launch {
                                    val urlToTest = if (state.endpointMode == EndpointMode.REMOTE_LAN) remoteUrl else localUrl
                                    val key = if (state.endpointMode == EndpointMode.REMOTE_LAN) remoteKey else ""
                                    health = withContext(Dispatchers.IO) { LlmClient.checkHealth(urlToTest, key) }
                                    testing = false
                                }
                            },
                        ) { Text(if (testing) "Testing…" else "Test connection") }
                    }
                    health?.let { h ->
                        Text(
                            if (h.ok) "Connected (${h.latencyMs} ms)" +
                                (if (h.models.isNotEmpty()) " · Models: ${h.models.take(3).joinToString()}" else "")
                            else "Failed: ${h.error} (${h.latencyMs} ms)",
                            color = if (h.ok) Wl.ok else Wl.danger,
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                }
            }
        }

        item {
            Section("Local server URL (on phone)") {
                Column(Modifier.cardRow().padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(
                        localUrl, { localUrl = it }, Modifier.fillMaxWidth(),
                        label = { Text("Local llama-server URL") }, singleLine = true,
                    )
                    FilledTonalButton(onClick = {
                        LlmManager.updateLocalUrl(context, localUrl)
                        context.toast("Local URL saved")
                    }) { Text("Save local URL") }
                }
            }
            Spacer(Modifier.height(24.dp))
        }
    }
}

@Composable
private fun ModelRow(model: LlmModel, state: LlmState, context: android.content.Context) {
    val installed = model.id in state.installedIds
    val active = state.activeModelId == model.id
    val dl = state.download?.takeIf { it.modelId == model.id }
    val badgeColor = when (model.tier) {
        ModelTier.PHONE_8GB -> Wl.ok
        ModelTier.PHONE_TIGHT -> Color(0xFFF59E0B)
        ModelTier.REMOTE_ONLY -> Wl.accent
    }
    val badgeText = when (model.tier) {
        ModelTier.PHONE_8GB -> "8 GB OK"
        ModelTier.PHONE_TIGHT -> "Tight"
        ModelTier.REMOTE_ONLY -> "Remote"
    }

    Column(Modifier.cardRow().padding(horizontal = 14.dp, vertical = 12.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) {
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    Text(model.name, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
                    Text(
                        badgeText,
                        Modifier.border(1.dp, badgeColor.copy(alpha = 0.6f), RoundedCornerShape(6.dp))
                            .padding(horizontal = 6.dp, vertical = 1.dp),
                        color = badgeColor,
                        style = MaterialTheme.typography.labelSmall,
                    )
                }
                Text(
                    "${model.params} · ${model.quant} · ${model.sizeLabel} · ~${model.ramNeededMb} MB RAM",
                    color = Wl.muted,
                    style = MaterialTheme.typography.labelSmall,
                )
                Text(model.summary, color = Wl.muted, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(top = 2.dp))
            }
            Spacer(Modifier.width(8.dp))
            when {
                model.isRemoteOnly -> FilledTonalButton(onClick = { LlmManager.selectModel(context, model) }) {
                    Text(if (active) "Active" else "Use")
                }
                dl != null -> TextButton(onClick = { LlmManager.cancelDownload() }) {
                    Text("Cancel", color = Wl.danger)
                }
                installed -> Row {
                    FilledTonalButton(onClick = { LlmManager.selectModel(context, model) }) {
                        Text(if (active) "Active" else "Use")
                    }
                    IconButton(onClick = {
                        if (model.source == ModelSource.CUSTOM_URL) LlmManager.removeCustomModel(context, model)
                        else LlmManager.deleteModel(context, model)
                    }) {
                        Icon(painterResource(R.drawable.ic_delete), "Delete", tint = Wl.danger)
                    }
                }
                else -> FilledTonalButton(
                    enabled = state.download == null,
                    onClick = { LlmManager.startDownload(context, model) },
                ) { Text("Get") }
            }
        }
        if (dl != null) {
            Spacer(Modifier.height(8.dp))
            LinearProgressIndicator(
                progress = { dl.fraction },
                modifier = Modifier.fillMaxWidth().height(6.dp).clip(CircleShape),
                color = Wl.accent,
                trackColor = Wl.surface2,
            )
            Text(
                "${(dl.bytesDone shr 20)} / ${(dl.bytesTotal shr 20)} MB (${(dl.fraction * 100).roundToInt()}%)",
                color = Wl.muted,
                style = MaterialTheme.typography.labelSmall,
                modifier = Modifier.padding(top = 4.dp),
            )
        }
    }
}

@Composable
private fun GpuTab(state: LlmState, hw: org.wlinux.app.llm.DeviceHardware) {
    val context = LocalContext.current
    val cfg = state.gpuConfig
    val estRamMb = remember(cfg, state.activeModelId) { cfg.estimateRamMb(state.activeModel) }
    val ramOk = state.activeModel.isRemoteOnly || estRamMb <= hw.safeModelBudgetMb
    val modelPath = remember(state.activeModelId) {
        if (state.activeModel.isRemoteOnly) "<model>.gguf"
        else LlmManager.modelFile(context, state.activeModel).absolutePath
    }
    val cmdPreview = remember(cfg, modelPath) { cfg.commandPreview(modelPath) }

    LazyColumn(Modifier.fillMaxSize()) {
        item {
            Section("Detected hardware") {
                Column(Modifier.cardRow().padding(14.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text("${hw.socName} · ${hw.abi} · ${hw.cpuCores} cores", fontWeight = FontWeight.SemiBold)
                    Text(
                        "RAM: ${hw.totalRamMb} MB total · ${hw.availableRamMb} MB free · ~${hw.safeModelBudgetMb} MB safe AI budget",
                        color = Wl.muted,
                        style = MaterialTheme.typography.bodySmall,
                    )
                    Text(
                        "GPU: ${if (hw.hasVulkan) "Vulkan ${hw.vulkanVersion}" else "No Vulkan"}" +
                            (if (hw.isAdreno) " (Adreno tuning enabled)" else "") +
                            (if (hw.hasArmDotProdHint) " · ARM64 NEON" else ""),
                        color = if (hw.hasVulkan) Wl.ok else Wl.muted,
                        style = MaterialTheme.typography.bodySmall,
                    )
                }
            }
        }

        item {
            Section("Optimization presets") {
                Column(Modifier.cardRow().padding(12.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        GpuPreset.entries.forEach { preset ->
                            FilterChip(
                                selected = cfg.preset == preset,
                                onClick = { LlmManager.applyPreset(context, preset) },
                                label = { Text(preset.label) },
                            )
                        }
                    }
                    Text(cfg.preset.summary, color = Wl.muted, style = MaterialTheme.typography.bodySmall)
                }
            }
        }

        item {
            Section("GPU & memory tuning") {
                Column(Modifier.cardRow().padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    ToggleRow("Vulkan GPU offload", "Use Adreno/Vulkan layers (-ngl)", cfg.useGpu) {
                        LlmManager.updateGpuConfig(context, cfg.copy(useGpu = it))
                    }
                    if (cfg.useGpu) {
                        Text("GPU layers (-ngl): ${cfg.gpuLayers}", style = MaterialTheme.typography.bodySmall)
                        Slider(
                            value = cfg.gpuLayers.toFloat(),
                            onValueChange = { LlmManager.updateGpuConfig(context, cfg.copy(gpuLayers = it.roundToInt())) },
                            valueRange = 0f..64f,
                        )
                    }
                    Text("CPU threads (-t): ${cfg.threads} (4 favors Snapdragon 7s Gen 3 big cores)", style = MaterialTheme.typography.bodySmall)
                    Slider(
                        value = cfg.threads.toFloat(),
                        onValueChange = { LlmManager.updateGpuConfig(context, cfg.copy(threads = it.roundToInt().coerceAtLeast(1))) },
                        valueRange = 1f..hw.cpuCores.toFloat().coerceAtLeast(2f),
                    )
                    Text("Context window (-c): ${cfg.contextSize} tokens", style = MaterialTheme.typography.bodySmall)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        listOf(1024, 1536, 2048, 4096, 8192).forEach { ctx ->
                            FilterChip(
                                selected = cfg.contextSize == ctx,
                                onClick = { LlmManager.updateGpuConfig(context, cfg.copy(contextSize = ctx)) },
                                label = { Text("$ctx", style = MaterialTheme.typography.labelSmall) },
                            )
                        }
                    }
                    ToggleRow("Flash Attention (-fa)", "Lower VRAM/RAM overhead during attention", cfg.flashAttention) {
                        LlmManager.updateGpuConfig(context, cfg.copy(flashAttention = it))
                    }
                    ToggleRow("Memory mapping (--mmap)", "Recommended on 8 GB phones to avoid double RAM copies", cfg.mmap) {
                        LlmManager.updateGpuConfig(context, cfg.copy(mmap = it))
                    }
                    Text("KV-cache quantization (-ctk / -ctv)", style = MaterialTheme.typography.bodySmall)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        KvCacheType.entries.forEach { kv ->
                            FilterChip(
                                selected = cfg.kvValueType == kv,
                                onClick = { LlmManager.updateGpuConfig(context, cfg.copy(kvKeyType = kv, kvValueType = kv)) },
                                label = { Text(kv.flag) },
                            )
                        }
                    }
                    if (!state.activeModel.isRemoteOnly) {
                        Text(
                            "Estimated RAM for ${state.activeModel.name}: ~$estRamMb MB " +
                                if (ramOk) "(fits 8 GB budget)" else "(may OOM — lower context or use 1.5B)",
                            color = if (ramOk) Wl.ok else Wl.danger,
                            style = MaterialTheme.typography.bodySmall,
                        )
                    }
                }
            }
        }

        item {
            Section("Tuned launch command") {
                Column(Modifier.cardRow().padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(
                        cmdPreview,
                        fontFamily = FontFamily.Monospace,
                        fontSize = 11.sp,
                        lineHeight = 15.sp,
                        color = Wl.accent,
                    )
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        FilledTonalButton(onClick = {
                            context.getSystemService(ClipboardManager::class.java)
                                .setPrimaryClip(ClipData.newPlainText("llama-server", cmdPreview))
                            context.toast("Command copied")
                        }) { Text("Copy command") }
                        Button(
                            onClick = {
                                val file = LlmManager.exportLaunchScript(context)
                                context.toast("Saved ${file.name} to ~/Files/llm/")
                            },
                            colors = ButtonDefaults.buttonColors(containerColor = Wl.button, contentColor = Color.White),
                        ) { Text("Export script") }
                    }
                }
            }
            Spacer(Modifier.height(24.dp))
        }
    }
}

@Composable
private fun ToggleRow(title: String, subtitle: String, checked: Boolean, onChange: (Boolean) -> Unit) {
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        Column(Modifier.weight(1f).padding(end = 8.dp)) {
            Text(title, fontWeight = FontWeight.Medium, style = MaterialTheme.typography.bodyMedium)
            Text(subtitle, color = Wl.muted, style = MaterialTheme.typography.labelSmall)
        }
        Switch(checked, onChange, colors = SwitchDefaults.colors(checkedTrackColor = Wl.switchOn, checkedThumbColor = Color.White))
    }
}

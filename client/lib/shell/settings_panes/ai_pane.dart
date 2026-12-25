import 'package:flutter/material.dart';

import '../../backend/ai_controller.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';
import 'ai_settings_card.dart';
import 'decision_settings_section.dart';
import 'model_picker_dialog.dart';

/// 分页 3：AI 终端与 Recall 决策模型（均随库同步，按选择键分开保存）
class AiPane extends StatefulWidget {
  const AiPane({
    super.key,
    required this.aiController,
    required this.baseUrlController,
    required this.apiKeyController,
    required this.modelController,
  });

  final AiController aiController;
  final TextEditingController baseUrlController;
  final TextEditingController apiKeyController;
  final TextEditingController modelController;

  @override
  State<AiPane> createState() => _AiPaneState();
}

class _AiPaneState extends State<AiPane> {
  AiFeedback? _chatFeedback;
  AiFeedback? _decisionFeedback;
  bool _fetchingModels = false;
  bool _saving = false;
  bool _savingDecision = false;
  bool _loaded = false;

  final _decisionEndpointCtrl = TextEditingController();
  final _decisionModelCtrl = TextEditingController();
  final _decisionKeyCtrl = TextEditingController();

  AiController get _ai => widget.aiController;
  TextEditingController get _baseUrlCtrl => widget.baseUrlController;
  TextEditingController get _keyCtrl => widget.apiKeyController;
  TextEditingController get _modelCtrl => widget.modelController;

  bool get _chatDirty =>
      _baseUrlCtrl.text.trim() != _ai.baseUrl.trim() ||
      _modelCtrl.text.trim() != _ai.model.trim() ||
      _keyCtrl.text.trim().isNotEmpty;

  bool get _decisionDirty =>
      _decisionEndpointCtrl.text.trim() != _ai.decisionEndpoint.trim() ||
      _decisionModelCtrl.text.trim() != _ai.decisionModel.trim() ||
      _decisionKeyCtrl.text.trim().isNotEmpty;

  @override
  void dispose() {
    _decisionEndpointCtrl.dispose();
    _decisionModelCtrl.dispose();
    _decisionKeyCtrl.dispose();
    super.dispose();
  }

  void _onChatFieldChanged(String _) {
    setState(() => _chatFeedback = null);
  }

  void _onDecisionFieldChanged(String _) {
    setState(() => _decisionFeedback = null);
  }

  Future<void> _pickModelFromServer() async {
    final baseUrl = _baseUrlCtrl.text.trim();
    if (baseUrl.isEmpty) {
      setState(
        () => _chatFeedback = (
          text: '请先填写 OpenAI-compatible Base URL。',
          tone: SynapTone.warn,
        ),
      );
      return;
    }
    setState(() {
      _fetchingModels = true;
      _chatFeedback = null;
    });
    try {
      final models = await _ai.fetchModels(
        baseUrl: baseUrl,
        apiKey: _keyCtrl.text.trim(),
      );
      if (!mounted) return;
      setState(() => _fetchingModels = false);
      if (models.isEmpty) {
        setState(
          () => _chatFeedback = (
            text: '未从服务器获取到可用模型。',
            tone: SynapTone.warn,
          ),
        );
        return;
      }
      final picked = await showDialog<String>(
        context: context,
        builder: (_) => ModelPickerDialog(
          models: models,
          initialModel: _modelCtrl.text.trim(),
        ),
      );
      if (!mounted || picked == null) return;
      setState(() {
        _modelCtrl.text = picked;
        _chatFeedback = (
          text: '已选择 $picked，点击「保存并生效」后应用。',
          tone: SynapTone.accent,
        );
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _fetchingModels = false;
        _chatFeedback = (text: '获取模型列表失败：$e', tone: SynapTone.danger);
      });
    }
  }

  Future<void> _save() async {
    setState(() {
      _saving = true;
      _chatFeedback = null;
    });
    try {
      await _ai.configure(
        baseUrl: _baseUrlCtrl.text.trim(),
        apiKey: _keyCtrl.text.trim(),
        model: _modelCtrl.text.trim(),
      );
      if (mounted) {
        _keyCtrl.clear();
        setState(
          () => _chatFeedback = (text: '模型配置已保存到当前库。', tone: SynapTone.ok),
        );
      }
    } catch (e) {
      if (mounted) {
        setState(
          () => _chatFeedback = (text: '配置失败：$e', tone: SynapTone.danger),
        );
      }
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  Future<void> _saveDecision() async {
    setState(() {
      _savingDecision = true;
      _decisionFeedback = null;
    });
    try {
      await _ai.configureDecision(
        endpoint: _decisionEndpointCtrl.text.trim(),
        apiKey: _decisionKeyCtrl.text.trim(),
        model: _decisionModelCtrl.text.trim(),
      );
      if (mounted) {
        _decisionKeyCtrl.clear();
        setState(
          () => _decisionFeedback = (text: '决策配置已保存到当前库。', tone: SynapTone.ok),
        );
      }
    } catch (e) {
      if (mounted) {
        setState(
          () =>
              _decisionFeedback = (text: '决策配置失败：$e', tone: SynapTone.danger),
        );
      }
    } finally {
      if (mounted) setState(() => _savingDecision = false);
    }
  }

  void _loadFromController(AiController ai) {
    _baseUrlCtrl.text = ai.baseUrl;
    _modelCtrl.text = ai.model;
    _keyCtrl.clear();
    _decisionEndpointCtrl.text = ai.decisionEndpoint;
    _decisionModelCtrl.text = ai.decisionModel;
    _decisionKeyCtrl.clear();
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final ai = _ai;
    if (!ai.ready) {
      _loaded = false;
      if (ai.lastError != null) {
        return AiNoticeBanner(
          icon: Icons.error_outline_rounded,
          text: ai.lastError!,
          tone: SynapTone.danger,
        );
      }
      return SynapSurface(
        padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 20),
        child: Row(
          children: [
            SizedBox(
              width: 16,
              height: 16,
              child: CircularProgressIndicator(
                strokeWidth: 2,
                color: t.accent,
              ),
            ),
            const SizedBox(width: 12),
            Text(
              '正在加载当前库的模型配置…',
              style: t.textStyle(SynapTextRole.caption),
            ),
          ],
        ),
      );
    }
    if (!_loaded) {
      _loaded = true;
      _loadFromController(ai);
    }
    final canWrite = ai.canWrite;
    final fieldFill = aiCardFieldFill(t);
    final (chatStatus, chatTone) = !ai.supported
        ? ('仅同步配置', SynapTone.neutral)
        : ai.isConfigured
        ? ('运行中', SynapTone.ok)
        : ('未配置', SynapTone.warn);
    final chatSubtitle = !ai.supported
        ? '仅本地内核库在本机消化整理，模型配置随当前库同步。'
        : ai.isConfigured
        ? '终端输入按场景串行消化，产出可预览草稿。'
        : '填好地址、模型与密钥后自动开始整理，输入照常 0ms 入队。';

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (!canWrite) ...[
          const AiNoticeBanner(
            icon: Icons.lock_outline_rounded,
            text: '当前连接不能写入库内设置，仅显示已保存的模型配置与决策配置。',
            tone: SynapTone.warn,
          ),
          const SizedBox(height: 14),
        ],
        AiServiceCard(
          icon: Icons.auto_awesome_outlined,
          iconActive: ai.isConfigured,
          title: 'AI 终端',
          subtitle: chatSubtitle,
          statusLabel: chatStatus,
          statusTone: chatTone,
          dirty: _chatDirty,
          feedback: _chatFeedback,
          footerHint: ai.hasApiKey
              ? '密钥已保存，留空保持不变'
              : '配置与密钥随当前库同步和导出',
          rows: [
            AiSettingRow(
              label: 'Base URL',
              caption: 'OpenAI 兼容',
              child: SynapTextField(
                controller: _baseUrlCtrl,
                prefixIcon: Icons.link_rounded,
                enabled: canWrite,
                fillColor: fieldFill,
                hintText: 'https://api.openai.com/v1',
                onChanged: _onChatFieldChanged,
              ),
            ),
            AiSettingRow(
              label: 'Model',
              child: LayoutBuilder(
                builder: (context, constraints) {
                  final stacked = constraints.maxWidth < 250;
                  final field = SynapTextField(
                    controller: _modelCtrl,
                    prefixIcon: Icons.memory_rounded,
                    enabled: canWrite,
                    fillColor: fieldFill,
                    hintText: 'gpt-4.1-mini / deepseek-chat',
                    onChanged: _onChatFieldChanged,
                  );
                  final fetchButton = SynapButton(
                    label: _fetchingModels ? '获取中…' : '获取列表',
                    icon: Icons.playlist_add_check_rounded,
                    kind: SynapButtonKind.secondary,
                    onPressed: !canWrite || _fetchingModels
                        ? null
                        : _pickModelFromServer,
                  );
                  if (stacked) {
                    return Column(
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        field,
                        const SizedBox(height: 8),
                        Align(
                          alignment: Alignment.centerRight,
                          child: fetchButton,
                        ),
                      ],
                    );
                  }
                  return Row(
                    crossAxisAlignment: CrossAxisAlignment.center,
                    children: [
                      Expanded(child: field),
                      const SizedBox(width: 8),
                      fetchButton,
                    ],
                  );
                },
              ),
            ),
            AiSettingRow(
              label: 'API Key',
              caption: ai.hasApiKey ? '已保存 · 随库同步' : '随库同步和导出',
              captionColor: ai.hasApiKey ? t.ok : null,
              savedDot: ai.hasApiKey,
              child: AiSecretField(
                controller: _keyCtrl,
                enabled: canWrite,
                hintText: ai.hasApiKey ? '已配置密钥（留空保持不变）' : 'sk-...',
                onChanged: _onChatFieldChanged,
              ),
            ),
          ],
          action: SynapButton(
            label: _saving ? '保存中…' : '保存并生效',
            icon: Icons.check_rounded,
            kind: SynapButtonKind.primary,
            onPressed: !canWrite || _saving ? null : _save,
          ),
        ),
        const SizedBox(height: 14),
        DecisionSettingsSection(
          endpointController: _decisionEndpointCtrl,
          modelController: _decisionModelCtrl,
          apiKeyController: _decisionKeyCtrl,
          hasApiKey: ai.hasDecisionApiKey,
          configured: ai.decisionConfigured,
          canWrite: canWrite,
          saving: _savingDecision,
          dirty: _decisionDirty,
          error: ai.decisionError,
          feedback: _decisionFeedback,
          onChanged: _onDecisionFieldChanged,
          onSave: _saveDecision,
        ),
      ],
    );
  }
}

import 'package:flutter/material.dart';

import '../../backend/ai_controller.dart';
import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';
import 'model_picker_dialog.dart';

/// 分页 3：AI 终端（模型服务随库同步，本机 Worker 按库启用）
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
  String? _message;
  bool _fetchingModels = false;
  bool _saving = false;
  bool _loaded = false;

  AiController get _ai => widget.aiController;
  TextEditingController get _baseUrlCtrl => widget.baseUrlController;
  TextEditingController get _keyCtrl => widget.apiKeyController;
  TextEditingController get _modelCtrl => widget.modelController;

  Future<void> _pickModelFromServer() async {
    final baseUrl = _baseUrlCtrl.text.trim();
    if (baseUrl.isEmpty) {
      setState(() => _message = '请先填写 OpenAI-compatible Base URL。');
      return;
    }
    setState(() {
      _fetchingModels = true;
      _message = null;
    });
    try {
      final models = await _ai.fetchModels(
        baseUrl: baseUrl,
        apiKey: _keyCtrl.text.trim(),
      );
      if (!mounted) return;
      setState(() => _fetchingModels = false);
      if (models.isEmpty) {
        setState(() => _message = '未从服务器获取到可用模型。');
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
        _message = '已选择模型：$picked（点击「保存并生效」后应用）';
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _fetchingModels = false;
        _message = '获取模型列表失败：$e';
      });
    }
  }

  Future<void> _save() async {
    setState(() => _saving = true);
    try {
      await _ai.configure(
        baseUrl: _baseUrlCtrl.text.trim(),
        apiKey: _keyCtrl.text.trim(),
        model: _modelCtrl.text.trim(),
      );
      if (mounted) {
        _keyCtrl.clear();
        setState(() => _message = '模型配置已保存到当前库。');
      }
    } catch (e) {
      if (mounted) setState(() => _message = '配置失败：$e');
    } finally {
      if (mounted) setState(() => _saving = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final ai = _ai;
    if (!ai.ready) {
      _loaded = false;
      return Text(ai.lastError ?? '正在加载当前库的模型配置…');
    }
    if (!_loaded) {
      _loaded = true;
      _baseUrlCtrl.text = ai.baseUrl;
      _modelCtrl.text = ai.model;
      _keyCtrl.clear();
    }
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        if (!ai.supported)
          SynapSurface(
            subtle: true,
            padding: const EdgeInsets.all(12),
            child: Text(
              '当前连接下本机不启动整理（仅本地内核库在本机消化）。模型配置随当前库同步。',
              style: t.textStyle(SynapTextRole.caption),
            ),
          )
        else if (ai.isConfigured)
          SynapSurface(
            subtle: true,
            padding: const EdgeInsets.all(12),
            child: Row(
              children: [
                Icon(
                  Icons.check_circle_outline_rounded,
                  size: 17,
                  color: t.accent,
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    '整理助手运行中：终端输入按场景串行消化，产出可预览草稿。',
                    style: t.textStyle(SynapTextRole.caption),
                  ),
                ),
              ],
            ),
          )
        else
          SynapSurface(
            subtle: true,
            padding: const EdgeInsets.all(12),
            child: Text(
              '尚未配置模型：终端输入照常 0ms 入队排队，填好下方 Base URL、Model 与 API Key 并保存后自动开始整理。',
              style: t.textStyle(SynapTextRole.caption),
            ),
          ),
        const SizedBox(height: 16),
        Text('OpenAI-compatible Base URL', style: t.sectionLabelStyle),
        const SizedBox(height: 6),
        SynapTextField(
          controller: _baseUrlCtrl,
          prefixIcon: Icons.link_rounded,
          hintText: 'https://api.openai.com/v1',
        ),
        const SizedBox(height: 14),
        Text('Model', style: t.sectionLabelStyle),
        const SizedBox(height: 6),
        Row(
          children: [
            Expanded(
              child: SynapTextField(
                controller: _modelCtrl,
                prefixIcon: Icons.memory_rounded,
                hintText: 'gpt-4.1-mini / deepseek-chat / qwen-plus',
              ),
            ),
            const SizedBox(width: 8),
            SynapButton(
              label: _fetchingModels ? '获取中…' : '获取列表',
              icon: Icons.playlist_add_check_rounded,
              kind: SynapButtonKind.secondary,
              onPressed: _fetchingModels ? null : _pickModelFromServer,
            ),
          ],
        ),
        const SizedBox(height: 14),
        Text('API Key（随当前库同步和导出）', style: t.sectionLabelStyle),
        const SizedBox(height: 6),
        TextField(
          controller: _keyCtrl,
          obscureText: true,
          style: TextStyle(fontSize: 14, color: t.textPrimary),
          decoration: InputDecoration(
            hintText: ai.hasApiKey ? '已配置密钥（留空保持不变）' : 'sk-...',
            hintStyle: TextStyle(fontSize: 14, color: t.textMuted),
            prefixIcon: Icon(Icons.key_rounded, size: 18, color: t.textMuted),
            isDense: true,
            filled: true,
            fillColor: t.surfaceSubtleBg,
            contentPadding: const EdgeInsets.symmetric(
              horizontal: 12,
              vertical: 10,
            ),
            enabledBorder: OutlineInputBorder(
              borderRadius: BorderRadius.circular(t.controlRadius),
              borderSide: BorderSide(color: t.border, width: t.borderWidth),
            ),
            focusedBorder: OutlineInputBorder(
              borderRadius: BorderRadius.circular(t.controlRadius),
              borderSide: BorderSide(color: t.accent, width: 1.4),
            ),
          ),
        ),
        if (_message != null) ...[
          const SizedBox(height: 10),
          Text(
            _message!,
            style: t.textStyle(SynapTextRole.caption).copyWith(color: t.accent),
          ),
        ],
        const SizedBox(height: 18),
        SynapButton(
          label: '保存并生效',
          icon: Icons.check_rounded,
          kind: SynapButtonKind.primary,
          onPressed: _saving ? null : _save,
        ),
      ],
    );
  }
}

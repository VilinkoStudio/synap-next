import 'package:flutter/material.dart';

import '../../design/synap_kit.dart';
import '../../design/synap_tokens.dart';
import 'ai_settings_card.dart';

/// Recall 决策评分配置。端点是完整 Decisions 地址，不走聊天模型列表。
class DecisionSettingsSection extends StatelessWidget {
  const DecisionSettingsSection({
    super.key,
    required this.endpointController,
    required this.modelController,
    required this.apiKeyController,
    required this.hasApiKey,
    required this.configured,
    required this.canWrite,
    required this.saving,
    required this.onSave,
    this.dirty = false,
    this.error,
    this.feedback,
    this.onChanged,
  });

  final TextEditingController endpointController;
  final TextEditingController modelController;
  final TextEditingController apiKeyController;
  final bool hasApiKey;
  final bool configured;
  final bool canWrite;
  final bool saving;
  final bool dirty;
  final VoidCallback onSave;
  final String? error;
  final AiFeedback? feedback;
  final ValueChanged<String>? onChanged;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final fieldFill = aiCardFieldFill(t);
    return AiServiceCard(
      icon: Icons.psychology_outlined,
      iconActive: configured,
      title: 'Recall 决策模型',
      subtitle: configured
          ? '仅 recall 显式开启评分时调用，与 AI 终端分开保存。'
          : '未配置时 recall 不会借用上方聊天服务。',
      statusLabel: configured ? '已配置' : '未配置',
      statusTone: configured ? SynapTone.ok : SynapTone.neutral,
      error: error,
      dirty: dirty,
      feedback: feedback,
      footerHint: hasApiKey ? '决策密钥已保存，留空保持不变' : '可选密钥 · 随当前库同步',
      rows: [
        AiSettingRow(
          label: '推理地址',
          caption: 'Decisions',
          child: SynapTextField(
            controller: endpointController,
            prefixIcon: Icons.link_rounded,
            enabled: canWrite,
            fillColor: fieldFill,
            hintText: 'https://example.test/v1/decisions',
            onChanged: onChanged,
          ),
        ),
        AiSettingRow(
          label: '决策 Model',
          child: SynapTextField(
            controller: modelController,
            prefixIcon: Icons.memory_rounded,
            enabled: canWrite,
            fillColor: fieldFill,
            hintText: '决策服务使用的模型名',
            onChanged: onChanged,
          ),
        ),
        AiSettingRow(
          label: 'API Key',
          caption: hasApiKey ? '已保存 · 随库同步' : '随库同步',
          captionColor: hasApiKey ? t.ok : null,
          savedDot: hasApiKey,
          child: AiSecretField(
            controller: apiKeyController,
            enabled: canWrite,
            hintText: hasApiKey ? '已配置密钥（留空保持不变）' : '可留空',
            onChanged: onChanged,
          ),
        ),
      ],
      note:
          '填写完整 Decisions 推理地址，例如兼容 System One 的评分 URL。不要填 OpenAI-compatible Base URL，也不会请求 /models。节点启动参数若覆盖了决策服务，这里只显示库内保存值，不代表节点当前实际使用的外部配置。',
      action: SynapButton(
        label: saving ? '保存中…' : '保存决策配置',
        icon: Icons.check_rounded,
        kind: dirty ? SynapButtonKind.primary : SynapButtonKind.secondary,
        onPressed: !canWrite || saving ? null : onSave,
      ),
    );
  }
}

import 'dart:convert';

import 'package:file_selector/file_selector.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter_file_dialog/flutter_file_dialog.dart';

import '../backend/live_session.dart';
import '../backend/synap_backend.dart';
import '../design/synap_kit.dart';
import '../design/synap_tokens.dart';
import 'plugin_review_dialog.dart';
import 'settings_panes/settings_group.dart';

enum _Kind {
  schemas('数据类型', '类型', Icons.table_rows_outlined),
  traits('能力', '能力', Icons.bolt_outlined),
  components('组件', '组件', Icons.widgets_outlined),
  implementations('能力实现', '实现', Icons.link_rounded),
  projections('投影', '投影', Icons.filter_list_rounded),
  views('视图', '视图', Icons.view_quilt_outlined);

  const _Kind(this.label, this.shortLabel, this.icon);
  final String label;
  final String shortLabel;
  final IconData icon;
}

typedef _Definition = ({_Kind kind, String id, Map<String, dynamic> row});

class PluginCatalogPane extends StatefulWidget {
  const PluginCatalogPane({super.key, required this.session});
  final LiveSessionController session;

  @override
  State<PluginCatalogPane> createState() => _PluginCatalogPaneState();
}

class _PluginCatalogPaneState extends State<PluginCatalogPane> {
  final _search = TextEditingController();
  String? _plugin;
  bool _all = false;
  bool _busy = false;
  bool _loading = false;
  String? _message;
  SynapTone _messageTone = SynapTone.ok;
  bool _issuesExpanded = false;

  String get _vault => widget.session.mode == BackendMode.localFfi
      ? widget.session.localVaultDir
      : widget.session.nodeUrl;

  @override
  void dispose() {
    _search.dispose();
    super.dispose();
  }

  Future<void> _run(
    Future<void> Function() action, {
    bool showProgress = true,
  }) async {
    if (_busy) return;
    setState(() {
      _busy = true;
      _loading = showProgress;
      _message = null;
    });
    try {
      await action();
    } catch (error) {
      if (mounted) {
        setState(() {
          _message = error.toString();
          _messageTone = SynapTone.danger;
        });
      }
    } finally {
      if (mounted) {
        setState(() {
          _busy = false;
          _loading = false;
        });
      }
    }
  }

  Future<void> _review(
    PluginManagement management,
    String title,
    Future<Map<String, dynamic>> Function(String) stage,
  ) async {
    if (mounted && _loading) setState(() => _loading = false);
    final applied = await showDialog<bool>(
      context: context,
      barrierDismissible: false,
      builder: (_) => PluginReviewDialog(
        management: management,
        title: title,
        vault: _vault,
        stage: stage,
      ),
    );
    if (applied != true || !mounted) return;
    setState(() => _loading = true);
    try {
      await widget.session.refreshCatalog();
      if (mounted) {
        setState(() {
          _message = '已应用到当前库';
          _messageTone = SynapTone.ok;
          if (!widget.session.plugins.any((p) => p['id'] == _plugin)) {
            _plugin = null;
          }
        });
      }
    } catch (error) {
      if (mounted) {
        setState(() {
          _message = '已应用，目录刷新失败：$error';
          _messageTone = SynapTone.warn;
        });
      }
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  Future<void> _install(PluginManagement management) => _run(() async {
    final file = await openFile();
    if (file == null || !mounted) return;
    final source = utf8.decode(await file.readAsBytes());
    if (!mounted) return;
    await _review(
      management,
      '安装预览 · ${file.name}',
      (draft) => management.stagePlugin(draft, source),
    );
  });

  Future<void> _export(PluginManagement management, String id) =>
      _run(() async {
        final source = await management.pluginSource(id);
        if (!mounted) return;
        final name =
            '${id.replaceAll(RegExp(r'[<>:"/\\|?*\x00-\x1f]'), '_')}.lua';
        final bytes = utf8.encode(source);
        if (!kIsWeb &&
            (defaultTargetPlatform == TargetPlatform.android ||
                defaultTargetPlatform == TargetPlatform.iOS)) {
          final path = await FlutterFileDialog.saveFile(
            params: SaveFileDialogParams(data: bytes, fileName: name),
          );
          if (path == null) return;
        } else {
          final location = await getSaveLocation(suggestedName: name);
          if (location == null) return;
          await XFile.fromData(
            bytes,
            name: name,
            mimeType: 'text/plain',
          ).saveTo(location.path);
        }
        if (mounted) {
          setState(() {
            _message = '已导出 $id 的插件源码';
            _messageTone = SynapTone.ok;
          });
        }
      });

  void _navigate({String? plugin, bool all = false}) {
    setState(() {
      _plugin = plugin;
      _all = all;
      _message = null;
      _search.clear();
    });
  }

  @override
  Widget build(BuildContext context) {
    final session = widget.session;
    final catalog = session.catalog;
    final backend = session.backend;
    final management = backend is PluginManagement
        ? backend as PluginManagement
        : null;
    final t = SynapTokens.of(context);
    if (catalog == null || backend == null) {
      if (session.connecting) {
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
                '正在加载插件目录…',
                style: t.textStyle(SynapTextRole.caption),
              ),
            ],
          ),
        );
      }
      return SettingsGroupCard(
        header: SettingsCardHeader(
          icon: Icons.link_off_rounded,
          iconTone: SynapTone.warn,
          title: '尚未连接到库',
          subtitle: session.error ?? '请重新连接后查看已安装插件与定义。',
        ),
        children: [
          Padding(
            padding: const EdgeInsets.all(14),
            child: Align(
              alignment: Alignment.centerRight,
              child: SynapButton(
                label: '重新连接',
                kind: SynapButtonKind.primary,
                onPressed: session.connect,
              ),
            ),
          ),
        ],
      );
    }

    final rows = <_Definition>[
      for (final kind in _Kind.values)
        for (final row
            in (catalog[kind.name] as List? ?? [])
                .whereType<Map<String, dynamic>>())
          (kind: kind, id: (row['id'] ?? row['name']) as String, row: row),
    ];
    final issues = catalog['issues'] as List? ?? const [];
    final query = _search.text.trim().toLowerCase();
    final browsing = _plugin != null || _all;
    final selected = rows
        .where(
          (def) =>
              (_all || def.row['plugin'] == _plugin) &&
              (query.isEmpty ||
                  [
                    def.id,
                    def.row['label'],
                    def.row['doc'],
                    def.row['plugin'],
                  ].join(' ').toLowerCase().contains(query)),
        )
        .toList();

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        if (!browsing)
          _buildOverviewHeader(t, session, management, rows.length)
        else
          _buildBrowseHeader(t, management),
        if (_message != null) ...[
          const SizedBox(height: 12),
          SettingsNoticeBanner(
            icon: switch (_messageTone) {
              SynapTone.ok => Icons.check_circle_outline_rounded,
              SynapTone.warn => Icons.warning_amber_rounded,
              SynapTone.danger => Icons.error_outline_rounded,
              _ => Icons.info_outline_rounded,
            },
            text: _message!,
            tone: _messageTone,
            selectable: _messageTone == SynapTone.danger,
          ),
        ],
        const SizedBox(height: 14),
        if (!browsing) ...[
          if (issues.isNotEmpty) ...[
            _buildIssuesCard(t, issues),
            const SizedBox(height: 14),
          ],
          if (session.plugins.isEmpty)
            const SettingsNoticeBanner(
              icon: Icons.extension_off_outlined,
              text: '当前库还没有安装任何插件，点击「从文件安装」添加 Lua 插件。',
            )
          else
            SettingsGroupCard(
              children: [
                for (final p in session.plugins) _pluginRow(t, p, rows),
              ],
            ),
        ] else ...[
          if (_plugin != null)
            for (final p in session.plugins.where((p) => p['id'] == _plugin))
              for (final old in (p['versions'] as List? ?? []).where(
                (v) => v['deprecated'] == true,
              )) ...[
                SettingsNoticeBanner(
                  icon: Icons.history_rounded,
                  tone: SynapTone.warn,
                  selectable: true,
                  text: "旧修订 ${old['version']} · ${old['entities']} 条记录仍在使用",
                ),
                const SizedBox(height: 10),
              ],
          SynapTextField(
            controller: _search,
            hintText: '搜索定义名称或说明',
            prefixIcon: Icons.search_rounded,
            fillColor: settingsFieldFill(t),
            onChanged: (_) => setState(() {}),
          ),
          const SizedBox(height: 14),
          if (selected.isEmpty)
            SettingsNoticeBanner(
              icon: Icons.search_off_rounded,
              text: query.isEmpty ? '暂无定义' : '没有匹配「${_search.text.trim()}」的定义',
            ),
          for (final kind in _Kind.values)
            if (selected.any((d) => d.kind == kind)) ...[
              _buildKindGroup(
                t,
                kind,
                selected.where((d) => d.kind == kind).toList(),
                backend,
                management,
              ),
              const SizedBox(height: 14),
            ],
        ],
      ],
    );
  }

  Widget _buildOverviewHeader(
    SynapTokens t,
    LiveSessionController session,
    PluginManagement? management,
    int defCount,
  ) {
    return SettingsGroupCard(
      header: SettingsCardHeader(
        icon: Icons.extension_outlined,
        iconActive: true,
        title: '已安装插件',
        badge: SynapBadge(
          label: '${session.plugins.length}',
          tone: SynapTone.accent,
        ),
        subtitle: '$defCount 项定义 · $_vault',
        trailing: SynapIconButton(
          icon: Icons.refresh_rounded,
          tooltip: '刷新目录',
          onPressed: _busy ? null : () => _run(session.refreshCatalog),
        ),
      ),
      showProgress: _loading,
      children: [
        Padding(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
          child: Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              SynapButton(
                icon: Icons.add_rounded,
                label: '从文件安装',
                kind: SynapButtonKind.primary,
                onPressed: _busy || management == null
                    ? null
                    : () => _install(management),
              ),
              SynapButton(
                label: '全部定义',
                icon: Icons.manage_search_rounded,
                kind: SynapButtonKind.secondary,
                onPressed: _busy ? null : () => _navigate(all: true),
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _buildBrowseHeader(SynapTokens t, PluginManagement? management) {
    final pluginId = _plugin;
    return SettingsGroupCard(
      showProgress: _loading,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(8, 10, 14, 10),
          child: LayoutBuilder(
            builder: (context, constraints) {
              final back = SynapButton(
                icon: Icons.arrow_back_rounded,
                kind: SynapButtonKind.ghost,
                compact: true,
                label: '插件列表',
                onPressed: _busy ? null : () => _navigate(),
              );
              final exportBtn = pluginId == null
                  ? null
                  : SynapButton(
                      label: '导出插件',
                      icon: Icons.file_download_outlined,
                      compact: true,
                      onPressed: _busy || management == null
                          ? null
                          : () => _export(management, pluginId),
                    );
              final titleWidget = Padding(
                padding: const EdgeInsets.symmetric(horizontal: 6),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      _all ? '全部定义' : pluginId ?? '',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: t
                          .textStyle(SynapTextRole.title)
                          .copyWith(fontSize: 14.5),
                    ),
                    Text(
                      _vault,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: t
                          .textStyle(SynapTextRole.caption)
                          .copyWith(fontSize: 11),
                    ),
                  ],
                ),
              );
              if (constraints.maxWidth < 330) {
                return Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    Row(
                      children: [
                        back,
                        const Spacer(),
                        ?exportBtn,
                      ],
                    ),
                    const SizedBox(height: 6),
                    titleWidget,
                  ],
                );
              }
              return Row(
                children: [
                  back,
                  const SizedBox(width: 4),
                  Expanded(child: titleWidget),
                  if (exportBtn != null) ...[
                    const SizedBox(width: 8),
                    exportBtn,
                  ],
                ],
              );
            },
          ),
        ),
      ],
    );
  }

  Widget _buildIssuesCard(SynapTokens t, List issues) {
    return SettingsGroupCard(
      children: [
        InkWell(
          onTap: () => setState(() => _issuesExpanded = !_issuesExpanded),
          hoverColor: t.hoverBg,
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 11),
            child: Row(
              children: [
                const SettingsIconBox(
                  icon: Icons.warning_amber_rounded,
                  tone: SynapTone.warn,
                  size: 30,
                  iconSize: 16,
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: Text(
                    '库诊断',
                    style: TextStyle(
                      fontSize: 13.5,
                      fontWeight: FontWeight.w600,
                      color: t.textPrimary,
                    ),
                  ),
                ),
                SynapBadge(label: '${issues.length} 项', tone: SynapTone.warn),
                const SizedBox(width: 6),
                Icon(
                  _issuesExpanded
                      ? Icons.keyboard_arrow_up_rounded
                      : Icons.keyboard_arrow_down_rounded,
                  size: 18,
                  color: t.textMuted,
                ),
              ],
            ),
          ),
        ),
        if (_issuesExpanded)
          for (final issue in issues)
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 9),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    '${issue['subject']}',
                    style: t
                        .textStyle(SynapTextRole.code)
                        .copyWith(fontSize: 12, fontWeight: FontWeight.w600),
                  ),
                  const SizedBox(height: 2),
                  Text(
                    '${issue['message']}',
                    style: t.textStyle(SynapTextRole.caption),
                  ),
                ],
              ),
            ),
      ],
    );
  }

  Widget _buildKindGroup(
    SynapTokens t,
    _Kind kind,
    List<_Definition> items,
    SynapBackend backend,
    PluginManagement? management,
  ) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(4, 0, 4, 6),
          child: Row(
            children: [
              Icon(kind.icon, size: 13.5, color: t.textMuted),
              const SizedBox(width: 6),
              Text(kind.label, style: t.sectionLabelStyle),
              const SizedBox(width: 6),
              Text(
                '${items.length}',
                style: t
                    .textStyle(SynapTextRole.caption)
                    .copyWith(fontSize: 11),
              ),
            ],
          ),
        ),
        SettingsGroupCard(
          children: [
            for (final def in items)
              SettingsTileRow(
                leading: SettingsIconBox(
                  icon: kind.icon,
                  size: 30,
                  iconSize: 15,
                ),
                title: def.id,
                titleMonospace: true,
                subtitle: _subtitleText(def),
                onTap: _busy
                    ? null
                    : () => _run(() => _detail(backend, management, def)),
              ),
          ],
        ),
      ],
    );
  }

  Widget _pluginRow(
    SynapTokens t,
    Map<String, dynamic> p,
    List<_Definition> rows,
  ) {
    final id = p['id'] as String;
    final defs = rows.where((def) => def.row['plugin'] == id);
    final counts = [
      for (final kind in _Kind.values)
        if (defs.any((def) => def.kind == kind))
          (
            label:
                '${defs.where((def) => def.kind == kind).length} ${kind.shortLabel}',
            kind: kind,
          ),
    ];
    final older = (p['versions'] as List? ?? []).any(
      (v) => v['deprecated'] == true,
    );
    return SettingsTileRow(
      leading: SettingsIconBox(
        icon: id == 'std' ? Icons.layers_outlined : Icons.extension_outlined,
        tone: older ? SynapTone.warn : null,
        active: !older && id == 'std',
        size: 32,
        iconSize: 17,
      ),
      title: id,
      meta: (counts.isEmpty && !older)
          ? null
          : Wrap(
              spacing: 5,
              runSpacing: 4,
              children: [
                for (final c in counts) _MiniChip(label: c.label),
                if (older) const SynapBadge(label: '旧修订', tone: SynapTone.warn),
              ],
            ),
      onTap: _busy ? null : () => _navigate(plugin: id),
    );
  }

  String _subtitleText(_Definition def) {
    return switch (def.kind) {
      _Kind.schemas => "${def.row['entities'] ?? 0} 条记录",
      _Kind.views => [
        def.row['label'],
        def.row['slot'],
        ...(def.row['density'] as List? ?? []),
      ].whereType<String>().join(' · '),
      _Kind.projections => "来源 · ${def.row['from']}",
      _ => def.row['doc'] as String? ?? '',
    };
  }

  Future<void> _detail(
    SynapBackend backend,
    PluginManagement? management,
    _Definition def,
  ) async {
    final detail = switch (def.kind) {
      _Kind.schemas => await backend.schemaInfo(def.id),
      _Kind.traits => await backend.traitInfo(def.id),
      _Kind.projections => await backend.projectionInfo(def.id),
      _Kind.views => await backend.viewInfo(def.id),
      _Kind.components when management != null =>
        await management.componentInfo(def.id),
      _ => def.row,
    };
    if (!mounted) return;
    setState(() => _loading = false);
    final remove = await showDialog<bool>(
      context: context,
      builder: (context) => _DefinitionDetailDialog(
        kind: def.kind,
        id: def.id,
        detail: detail,
        canRemove: def.kind == _Kind.views && management != null,
      ),
    );
    if (remove == true && mounted && management != null) {
      await _review(
        management,
        '移除视图 · ${def.id}',
        (draft) => management.stageRemoveView(draft, def.id),
      );
    }
  }
}

class _MiniChip extends StatelessWidget {
  const _MiniChip({required this.label});
  final String label;

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
      decoration: BoxDecoration(
        color: settingsFieldFill(t),
        borderRadius: BorderRadius.circular(5),
        border: Border.all(color: t.border, width: 0.75),
      ),
      child: Text(
        label,
        style: TextStyle(
          fontSize: 10.5,
          color: t.textSecondary,
          fontFeatures: const [FontFeature.tabularFigures()],
        ),
      ),
    );
  }
}

class _DefinitionDetailDialog extends StatefulWidget {
  const _DefinitionDetailDialog({
    required this.kind,
    required this.id,
    required this.detail,
    required this.canRemove,
  });

  final _Kind kind;
  final String id;
  final Map<String, dynamic> detail;
  final bool canRemove;

  @override
  State<_DefinitionDetailDialog> createState() =>
      _DefinitionDetailDialogState();
}

class _DefinitionDetailDialogState extends State<_DefinitionDetailDialog> {
  bool _showRender = false;

  static const _labels = {
    'plugin': '所属插件',
    'doc': '说明',
    'entities': '记录数',
    'fields': '字段',
    'components': '组件',
    'traits': '能力',
    'construct': '构造参数',
    'read': '读取字段',
    'write': '写入方法',
    'from': '数据来源',
    'slot': '显示位置',
    'density': '显示密度',
    'match': '匹配条件',
    'label': '显示名称',
    'schema': '数据类型',
    'trait': '能力',
    'methods': '方法',
    'revision': '修订',
  };

  static const _codeKeys = {
    'fields',
    'components',
    'traits',
    'construct',
    'read',
    'write',
    'from',
    'match',
    'schema',
    'trait',
    'methods',
    'revision',
  };

  @override
  Widget build(BuildContext context) {
    final t = SynapTokens.of(context);
    final entries = [
      for (final e in _labels.entries)
        if (widget.detail[e.key] case final value?
            when value != '' &&
                !(value is Iterable && value.isEmpty) &&
                !(value is Map && value.isEmpty))
          (key: e.key, label: e.value, value: value),
    ];
    final render = widget.detail['render'];

    return Dialog(
      backgroundColor: Colors.transparent,
      insetPadding: const EdgeInsets.all(24),
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 500, maxHeight: 560),
        child: SettingsGroupCard(
          header: SettingsCardHeader(
            icon: widget.kind.icon,
            iconActive: true,
            title: widget.id,
            badge: SynapBadge(label: widget.kind.label, tone: SynapTone.accent),
            trailing: SynapIconButton(
              icon: Icons.close_rounded,
              tooltip: '关闭',
              onPressed: () => Navigator.pop(context),
            ),
          ),
          footer: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
            child: Row(
              mainAxisAlignment: MainAxisAlignment.end,
              children: [
                if (widget.canRemove) ...[
                  SynapButton(
                    label: '移除视图…',
                    kind: SynapButtonKind.danger,
                    onPressed: () => Navigator.pop(context, true),
                  ),
                  const SizedBox(width: 8),
                ],
                SynapButton(
                  label: '关闭',
                  onPressed: () => Navigator.pop(context),
                ),
              ],
            ),
          ),
          children: [
            ConstrainedBox(
              constraints: const BoxConstraints(maxHeight: 380),
              child: SingleChildScrollView(
                padding: const EdgeInsets.all(14),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.stretch,
                  children: [
                    if (entries.isNotEmpty)
                      SynapSurface(
                        subtle: true,
                        padding: EdgeInsets.zero,
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            for (var i = 0; i < entries.length; i++) ...[
                              if (i > 0)
                                const Padding(
                                  padding: EdgeInsets.symmetric(horizontal: 12),
                                  child: SynapDivider(),
                                ),
                              Padding(
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 12,
                                  vertical: 9,
                                ),
                                child: Column(
                                  crossAxisAlignment: CrossAxisAlignment.start,
                                  children: [
                                    Text(
                                      entries[i].label,
                                      style: t.sectionLabelStyle,
                                    ),
                                    const SizedBox(height: 3),
                                    SelectableText(
                                      _display(
                                        entries[i].key == 'construct' &&
                                                entries[i].value is Map
                                            ? entries[i].value['args']
                                            : entries[i].value,
                                      ),
                                      style: _codeKeys.contains(entries[i].key)
                                          ? t
                                                .textStyle(SynapTextRole.code)
                                                .copyWith(fontSize: 12)
                                          : t
                                                .textStyle(SynapTextRole.body)
                                                .copyWith(fontSize: 13),
                                    ),
                                  ],
                                ),
                              ),
                            ],
                          ],
                        ),
                      ),
                    if (render != null) ...[
                      const SizedBox(height: 12),
                      SynapSurface(
                        subtle: true,
                        padding: EdgeInsets.zero,
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.stretch,
                          children: [
                            InkWell(
                              onTap: () =>
                                  setState(() => _showRender = !_showRender),
                              child: Padding(
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 12,
                                  vertical: 10,
                                ),
                                child: Row(
                                  children: [
                                    Icon(
                                      Icons.data_object_rounded,
                                      size: 15,
                                      color: t.textSecondary,
                                    ),
                                    const SizedBox(width: 8),
                                    Expanded(
                                      child: Text(
                                        '视图结构',
                                        style: TextStyle(
                                          fontSize: 13,
                                          fontWeight: FontWeight.w500,
                                          color: t.textPrimary,
                                        ),
                                      ),
                                    ),
                                    Icon(
                                      _showRender
                                          ? Icons.keyboard_arrow_up_rounded
                                          : Icons.keyboard_arrow_down_rounded,
                                      size: 18,
                                      color: t.textMuted,
                                    ),
                                  ],
                                ),
                              ),
                            ),
                            if (_showRender) ...[
                              const SynapDivider(),
                              Container(
                                color: settingsFieldFill(t),
                                padding: const EdgeInsets.all(12),
                                child: SelectableText(
                                  const JsonEncoder.withIndent(
                                    '  ',
                                  ).convert(render),
                                  style: t
                                      .textStyle(SynapTextRole.code)
                                      .copyWith(fontSize: 11.5),
                                ),
                              ),
                            ],
                          ],
                        ),
                      ),
                    ],
                  ],
                ),
              ),
            ),
          ],
        ),
      ),
    );
  }

  String _display(dynamic value) {
    if (value is Map) {
      return value.entries
          .where((e) => e.value != null)
          .map(
            (e) =>
                '${e.key}  ${e.value is Map ? jsonEncode(e.value) : _display(e.value)}',
          )
          .join('\n');
    }
    if (value is List) return value.join(' · ');
    return '$value';
  }
}

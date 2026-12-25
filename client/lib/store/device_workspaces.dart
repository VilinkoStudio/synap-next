import 'dart:convert';

import 'package:shared_preferences/shared_preferences.dart';

import 'ui_settings.dart';

/// 客户端数据源模式：
/// - `localFfi`：原生端内置 Rust 内核（`synap-bridge`）；
/// - `remoteHttp`：远端 `synap-node`（Web 端默认；原生端可随时切换）。
///
/// 演示不再是独立模式：空库引导页提供「载入演示工作区」，
/// 把预设包（`DemoPreset`）写进当前真实库，之后全走同一链路。
enum BackendMode { localFfi, remoteHttp }

/// 本机登记的一个工作区：本地库目录或 HTTP 节点。不含凭据。
class DeviceWorkspace {
  const DeviceWorkspace({
    required this.id,
    required this.name,
    required this.mode,
    required this.location,
  });

  final String id;
  final String name;
  final BackendMode mode;
  final String location;

  DeviceWorkspace copyWith({String? name}) => DeviceWorkspace(
    id: id,
    name: name ?? this.name,
    mode: mode,
    location: location,
  );

  Map<String, String> toJson() => {
    'id': id,
    'name': name,
    'mode': mode.name,
    'location': location,
  };

  static DeviceWorkspace? tryParse(Object? raw) {
    if (raw is! Map) return null;
    final id = raw['id'];
    final name = raw['name'];
    final modeName = raw['mode'];
    final location = raw['location'];
    if (id is! String ||
        name is! String ||
        modeName is! String ||
        location is! String) {
      return null;
    }
    final mode = BackendMode.values.asNameMap()[modeName];
    if (mode == null) return null;
    final normalized = normalizeWorkspaceLocation(mode, location);
    if (normalized == null) return null;
    final resolvedId = id.trim().isEmpty
        ? workspaceId(mode, normalized)
        : id.trim();
    final resolvedName = name.trim().isEmpty
        ? defaultWorkspaceName(mode, normalized)
        : name.trim();
    return DeviceWorkspace(
      id: resolvedId,
      name: resolvedName,
      mode: mode,
      location: normalized,
    );
  }

  @override
  bool operator ==(Object other) =>
      other is DeviceWorkspace &&
      other.id == id &&
      other.name == name &&
      other.mode == mode &&
      other.location == location;

  @override
  int get hashCode => Object.hash(id, name, mode, location);
}

/// SharedPreferences 中的独立表键：`ui.workspaces.v1`。
const deviceWorkspacesPreference = 'workspaces.v1';

const _legacyConnectionKey = 'ui.connection';
const _legacyRecentVaultsKey = 'ui.recentVaults';

class DeviceWorkspaceSnapshot {
  const DeviceWorkspaceSnapshot({
    required this.items,
    required this.selectedId,
    required this.loadedExistingTable,
  });

  final List<DeviceWorkspace> items;
  final String selectedId;
  final bool loadedExistingTable;

  DeviceWorkspace get selected {
    for (final item in items) {
      if (item.id == selectedId) return item;
    }
    return items.first;
  }
}

String workspaceId(BackendMode mode, String location) =>
    '${mode.name}:$location';

String defaultWorkspaceName(BackendMode mode, String location) {
  if (mode == BackendMode.remoteHttp) {
    final uri = Uri.tryParse(location);
    if (uri != null && uri.host.isNotEmpty) {
      return uri.hasPort ? '${uri.host}:${uri.port}' : uri.host;
    }
    return location;
  }
  final parts = location
      .split(RegExp(r'[\\/]'))
      .where((part) => part.isNotEmpty);
  return parts.isEmpty ? '本地库' : parts.last;
}

/// 规范化位置；空地址、含凭据或不合法的节点 URL 返回 null。
String? normalizeWorkspaceLocation(BackendMode mode, String location) {
  final trimmed = location.trim();
  if (trimmed.isEmpty) return null;
  if (mode == BackendMode.localFfi) {
    // 保留根目录，尤其不能把 Windows 的 C:\ 变成 C:。
    if (RegExp(r'^[A-Za-z]:[\\/]$').hasMatch(trimmed)) return trimmed;
    final path = trimmed.replaceFirst(RegExp(r'[\\/]+$'), '');
    return path.isEmpty ? trimmed[0] : path;
  }
  final uri = Uri.tryParse(trimmed);
  if (uri == null ||
      uri.host.isEmpty ||
      uri.userInfo.isNotEmpty ||
      uri.hasQuery ||
      uri.hasFragment ||
      (uri.scheme != 'http' && uri.scheme != 'https')) {
    return null;
  }
  return uri.toString().replaceFirst(RegExp(r'/+$'), '');
}

DeviceWorkspace? makeWorkspace({
  required BackendMode mode,
  required String location,
  String? name,
}) {
  final normalized = normalizeWorkspaceLocation(mode, location);
  if (normalized == null) return null;
  final resolvedName = name?.trim() ?? '';
  return DeviceWorkspace(
    id: workspaceId(mode, normalized),
    name: resolvedName.isEmpty
        ? defaultWorkspaceName(mode, normalized)
        : resolvedName,
    mode: mode,
    location: normalized,
  );
}

List<DeviceWorkspace> dedupeWorkspaces(Iterable<DeviceWorkspace> items) {
  final seen = <String>{};
  final result = <DeviceWorkspace>[];
  for (final item in items) {
    final normalized = makeWorkspace(
      mode: item.mode,
      location: item.location,
      name: item.name,
    );
    if (normalized == null) continue;
    if (!seen.add(normalized.id)) continue;
    result.add(normalized);
  }
  return result;
}

DeviceWorkspaceSnapshot bootstrapDeviceWorkspaces({
  required UiSettings? settings,
  required bool localAvailable,
  required String defaultNodeUrl,
  required String defaultVaultDir,
  required BackendMode fallbackMode,
  required String fallbackNodeUrl,
  required String fallbackVaultDir,
}) {
  final saved = settings?.text(deviceWorkspacesPreference);
  final stored = saved == null ? null : _parseTable(saved);
  final data =
      stored ??
      (settings == null
          ? null
          : _migrateLegacy(
              settings.preferences,
              defaultNodeUrl: defaultNodeUrl,
            ));
  final items = dedupeWorkspaces(data?.items ?? const []);
  final usable = items.where(
    (entry) => localAvailable || entry.mode == BackendMode.remoteHttp,
  );
  var selected =
      usable.where((entry) => entry.id == data?.selectedId).firstOrNull ??
      usable.firstOrNull;
  final restored = selected != null;
  if (selected == null) {
    // 已有可用列表时不补默认项，用户移除的工作区不能在重启后复活。
    selected =
        makeWorkspace(
          mode: fallbackMode,
          location: fallbackMode == BackendMode.localFfi
              ? fallbackVaultDir
              : fallbackNodeUrl,
        ) ??
        (localAvailable
            ? makeWorkspace(
                mode: BackendMode.localFfi,
                location: defaultVaultDir,
              )
            : null) ??
        makeWorkspace(
          mode: BackendMode.remoteHttp,
          location: 'http://127.0.0.1:8790',
        )!;
    items.add(selected);
  }
  return DeviceWorkspaceSnapshot(
    items: List.unmodifiable(items),
    selectedId: selected.id,
    loadedExistingTable: restored,
  );
}

Future<void> saveDeviceWorkspaces(
  UiSettings settings,
  List<DeviceWorkspace> items,
  String selectedId,
) async {
  final payload = jsonEncode({
    'selected': selectedId,
    'items': [for (final item in items) item.toJson()],
  });
  await settings.setText(deviceWorkspacesPreference, payload);
}

Future<void> clearLegacyConnectionKeys(UiSettings settings) async {
  await settings.preferences.remove(_legacyConnectionKey);
  await settings.preferences.remove(_legacyRecentVaultsKey);
}

({List<DeviceWorkspace> items, String selectedId})? _parseTable(String raw) {
  try {
    final decoded = jsonDecode(raw);
    if (decoded is! Map) return null;
    final rawItems = decoded['items'];
    if (rawItems is! List) return null;
    final items = <DeviceWorkspace>[
      for (final item in rawItems) ?DeviceWorkspace.tryParse(item),
    ];
    final selected = decoded['selected'];
    return (items: items, selectedId: selected is String ? selected : '');
  } catch (_) {
    return null;
  }
}

({List<DeviceWorkspace> items, String selectedId}) _migrateLegacy(
  SharedPreferences preferences, {
  required String defaultNodeUrl,
}) {
  final items = <DeviceWorkspace>[];
  var selectedId = '';

  void add(DeviceWorkspace? workspace, {bool select = false}) {
    if (workspace == null) return;
    if (items.every((item) => item.id != workspace.id)) {
      items.add(workspace);
    }
    if (select) selectedId = workspace.id;
  }

  // 本地内核临时不可用时也要迁移路径，只在选择和展示时过滤。
  final recent = preferences.getStringList(_legacyRecentVaultsKey) ?? const [];
  for (final path in recent) {
    add(makeWorkspace(mode: BackendMode.localFfi, location: path));
  }

  final saved = preferences.getStringList(_legacyConnectionKey);
  if (saved != null && saved.length == 3) {
    final mode = BackendMode.values.asNameMap()[saved[0]];
    final url = saved[1];
    final vault = saved[2];
    final usedRemote = mode == BackendMode.remoteHttp;
    final normalizedUrl = normalizeWorkspaceLocation(
      BackendMode.remoteHttp,
      url,
    );
    final unusedDefaultUrl =
        !usedRemote &&
        (normalizedUrl ==
                normalizeWorkspaceLocation(
                  BackendMode.remoteHttp,
                  defaultNodeUrl,
                ) ||
            normalizedUrl == 'http://127.0.0.1:8790');
    if (!unusedDefaultUrl) {
      add(
        makeWorkspace(mode: BackendMode.remoteHttp, location: url),
        select: usedRemote,
      );
    }
    if (vault.trim().isNotEmpty) {
      add(
        makeWorkspace(mode: BackendMode.localFfi, location: vault),
        select: mode != BackendMode.remoteHttp,
      );
    }
  }

  return (items: items, selectedId: selectedId);
}

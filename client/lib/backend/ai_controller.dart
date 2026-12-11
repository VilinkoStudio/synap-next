import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:http/http.dart' as http;

import 'ai_bridge.dart';
import 'live_session.dart';
import 'synap_backend.dart';
import '../store/ui_settings.dart';

/// 单条 AI 执行步骤轨迹（turn / tool_call / tool_result / text / done / error）。
@immutable
class LiveAiStep {
  const LiveAiStep({
    required this.kind,
    required this.title,
    this.detail,
    this.ok,
    this.atMs,
  });

  factory LiveAiStep.fromJson(Map<String, dynamic> map) => LiveAiStep(
    kind: '${map['kind'] ?? 'step'}',
    title: '${map['title'] ?? ''}',
    detail: map['detail'] as String?,
    ok: map['ok'] as bool?,
    atMs: map['at_ms'] as int?,
  );

  final String kind;
  final String title;
  final String? detail;
  final bool? ok;
  final int? atMs;
}

/// 进程内 AI 队列的一条真实运行项。
@immutable
class LiveAiEntry {
  const LiveAiEntry({
    required this.id,
    required this.sceneId,
    required this.text,
    required this.status,
    this.sceneTitle,
    this.profile,
    this.parentId,
    this.draftId,
    this.summary,
    this.error,
    this.changes,
    this.sources = const {},
    this.outputs = const [],
    this.steps = const [],
  });

  factory LiveAiEntry.fromJson(Map<String, dynamic> map) => LiveAiEntry(
    id: '${map['id'] ?? ''}',
    sceneId: '${map['scene_id'] ?? ''}',
    sceneTitle: map['scene_title'] as String?,
    text: '${map['text'] ?? ''}',
    status: '${map['status'] ?? 'pending'}',
    profile: map['profile'] as String? ?? map['intent_hint'] as String?,
    parentId: map['parent_id'] as String?,
    draftId: map['draft_id'] as String?,
    summary: map['summary'] as String?,
    error: map['error'] as String?,
    changes: map['changes'] as Map<String, dynamic>?,
    sources: Map<String, String>.from(map['sources'] as Map? ?? {}),
    outputs: [for (final o in (map['outputs'] as List? ?? const [])) '$o'],
    steps: [
      for (final s in (map['steps'] as List? ?? const []))
        if (s is Map) LiveAiStep.fromJson(s.cast<String, dynamic>()),
    ],
  );

  final String id;
  final String sceneId;
  final String? sceneTitle;
  final String text;
  final String status;
  final String? profile;
  final String? parentId;
  final String? draftId;
  final String? summary;
  final String? error;
  final Map<String, dynamic>? changes;
  final Map<String, String> sources;
  final List<String> outputs;
  final List<LiveAiStep> steps;

  bool get isVisibleInTerminal => status != 'dismissed';
  bool get isRunning => status == 'pending' || status == 'processing';
  bool get needsAttention => status == 'failed' || status == 'awaiting_review';
  bool get affectsCatalog =>
      outputs.isNotEmpty ||
      (changes?['definitions'] as List? ?? []).isNotEmpty ||
      [
        'created',
        'changed',
        'deleted',
      ].any((key) => (changes?['entities']?[key] ?? 0) != 0);
}

/// 进程内 AI 控制器：连接 `synap-bridge` 的异步队列与实时工具调用流。
class AiController extends ChangeNotifier {
  AiController();
  SynapBackend? _backend;
  LiveSessionController? _session;
  bool _receivedSnapshot = false;
  String? _localVault;
  StreamSubscription<void>? _profiles;
  Future<void> _pendingRefresh = Future.value();
  bool _ready = false;
  bool get ready => _ready;

  void bind(LiveSessionController session) {
    _session = session;
    final backend =
        session.connecting || session.error != null || !session.isLive
        ? null
        : session.backend;
    if (identical(backend, _backend)) return;
    _backend = backend;
    _profiles?.cancel();
    _sub?.cancel();
    _sub = null;
    if (_subId case final id?) aiWatchCancel(BigInt.from(id));
    _subId = null;
    _localVault = backend != null && session.mode == BackendMode.localFfi
        ? session.localVaultDir
        : null;
    _ready = false;
    _enabled = false;
    _hasApiKey = false;
    _entries = const [];
    _receivedSnapshot = false;
    _lastError = null;
    _baseUrl = const ModelService().url;
    _model = const ModelService().model;
    _sessionApiKey = '';
    notifyListeners();
    if (backend == null) return;
    void failed(Object e) {
      if (!identical(backend, _backend)) return;
      _lastError = '$e';
      _ready = false;
      notifyListeners();
    }

    _profiles = UiSettings.serviceChanges(backend).listen(
      (_) {
        _refresh(backend).catchError(failed);
      },
      onError: failed,
      onDone: () => failed('配置订阅已断开，请重新连接'),
    );
  }

  Future<void> _refresh(SynapBackend backend) {
    final update = _pendingRefresh.then((_) async {
      if (!identical(backend, _backend)) return;
      final profile = await UiSettings.readService(backend);
      if (!identical(backend, _backend)) return;
      final vault = _localVault;
      // 没有独立开关：本机直连库且配好 key + model 即自动整理。
      final enabled =
          vault != null &&
          profile.key.isNotEmpty &&
          profile.model.trim().isNotEmpty;
      final changed =
          !_ready ||
          _enabled != enabled ||
          _baseUrl != profile.url ||
          _model != profile.model ||
          _sessionApiKey != profile.key;
      if (changed && vault != null) {
        await aiConfigure(
          dataDir: vault,
          enabled: enabled,
          baseUrl: profile.url,
          apiKey: profile.key,
          model: profile.model,
        );
        if (!identical(backend, _backend)) return;
        startWatching();
      }
      _baseUrl = profile.url;
      _model = profile.model;
      _sessionApiKey = profile.key;
      _hasApiKey = profile.key.isNotEmpty;
      _enabled = enabled;
      _ready = true;
      _lastError = null;
      notifyListeners();
    });
    _pendingRefresh = update.catchError((Object _) {});
    return update;
  }

  static int _nextSubId = 1;

  bool _enabled = false;
  String _baseUrl = const ModelService().url;
  String _model = const ModelService().model;
  String _sessionApiKey = '';
  bool _hasApiKey = false;
  String? _lastError;
  List<LiveAiEntry> _entries = const [];
  StreamSubscription<String>? _sub;
  int? _subId;

  bool get supported => _localVault != null;
  bool get isConfigured => _enabled;
  String get baseUrl => _baseUrl;
  String get model => _model;
  bool get hasApiKey => _hasApiKey;
  String? get lastError => _lastError;
  List<LiveAiEntry> get entries => _entries;

  List<LiveAiEntry> entriesForScene(String sceneId) => [
    for (final e in _entries)
      if (e.sceneId == sceneId && e.isVisibleInTerminal) e,
  ];

  void startWatching() {
    if (!supported || _sub != null) return;
    final id = _nextSubId++;
    _subId = id;
    _sub = aiWatchStart(BigInt.from(id)).listen(
      (raw) {
        if (_subId != id) return;
        try {
          final decoded = jsonDecode(raw);
          if (decoded is Map<String, dynamic>) {
            applySnapshot(decoded);
          } else if (decoded is Map) {
            applySnapshot(decoded.cast<String, dynamic>());
          }
        } catch (_) {}
      },
      onError: (Object e) {
        if (_subId != id) return;
        _lastError = '$e';
        notifyListeners();
      },
    );
  }

  @visibleForTesting
  void applySnapshot(Map<String, dynamic> snap) {
    final list = snap['entries'];
    if (list is List) {
      final previous = {for (final e in _entries) e.id: e.status};
      _entries = [
        for (final item in list)
          if (item is Map) LiveAiEntry.fromJson(item.cast<String, dynamic>()),
      ];
      final session = _session;
      final backend = _backend;
      if (_receivedSnapshot &&
          session != null &&
          backend != null &&
          _entries.any(
            (e) =>
                e.status == 'applied' &&
                previous[e.id] != 'applied' &&
                e.affectsCatalog,
          )) {
        unawaited(
          session.refreshCatalog().catchError((Object error) {
            if (!identical(backend, _backend)) return;
            _lastError = '刷新目录失败 · $error';
            notifyListeners();
          }),
        );
      }
      _receivedSnapshot = true;
    }
    notifyListeners();
  }

  Future<void> configure({
    required String baseUrl,
    required String apiKey,
    required String model,
  }) async {
    _lastError = null;
    final cleanUrl = _normalizeBaseUrl(baseUrl);
    final backend = _backend;
    if (backend == null || !_ready) throw StateError('请先连接并加载当前库的设置');
    if (cleanUrl != _baseUrl && _hasApiKey && apiKey.trim().isEmpty) {
      throw StateError('更改端点时请重新填写 API Key');
    }
    try {
      if (cleanUrl != _baseUrl ||
          model.trim() != _model ||
          apiKey.trim().isNotEmpty ||
          !_hasApiKey) {
        await UiSettings.saveService(
          backend,
          cleanUrl,
          model.trim(),
          apiKey.trim(),
        );
      }
      await _refresh(backend);
    } catch (e) {
      if (identical(backend, _backend)) {
        _lastError = '$e';
        notifyListeners();
      }
      rethrow;
    }
  }

  /// 通过带 `/v1` 后缀的 Base URL 请求 `GET <base_url>/models` 拉取可用模型列表。
  Future<List<String>> fetchModels({
    required String baseUrl,
    String apiKey = '',
  }) async {
    final cleanUrl = _normalizeBaseUrl(baseUrl);
    if (cleanUrl.isEmpty) {
      throw StateError('请先填写 Base URL');
    }
    if (cleanUrl != _baseUrl && apiKey.trim().isEmpty && _hasApiKey) {
      throw StateError('更改端点时请重新填写 API Key');
    }
    final effectiveKey = apiKey.trim().isEmpty ? _sessionApiKey : apiKey.trim();
    final uri = Uri.parse('$cleanUrl/models');
    final headers = <String, String>{
      'accept': 'application/json',
      if (effectiveKey.isNotEmpty) 'authorization': 'Bearer $effectiveKey',
    };
    final res = await http
        .get(uri, headers: headers)
        .timeout(const Duration(seconds: 15));
    if (res.statusCode < 200 || res.statusCode >= 300) {
      throw StateError('拉取失败 (${res.statusCode})：${res.body}');
    }
    final decoded = jsonDecode(res.body);
    final ids = <String>{};
    if (decoded is Map) {
      final list = decoded['data'] ?? decoded['models'];
      if (list is List) {
        for (final item in list) {
          if (item is Map && item['id'] is String) {
            final id = (item['id'] as String).trim();
            if (id.isNotEmpty) ids.add(id);
          } else if (item is String && item.trim().isNotEmpty) {
            ids.add(item.trim());
          }
        }
      }
    } else if (decoded is List) {
      for (final item in decoded) {
        if (item is Map && item['id'] is String) {
          ids.add((item['id'] as String).trim());
        } else if (item is String && item.trim().isNotEmpty) {
          ids.add(item.trim());
        }
      }
    }
    final sorted = ids.toList()..sort();
    if (sorted.isEmpty) {
      throw StateError('接口返回成功但未解析到模型列表');
    }
    return sorted;
  }

  String _normalizeBaseUrl(String raw) {
    var out = raw.trim();
    while (out.endsWith('/')) {
      out = out.substring(0, out.length - 1);
    }
    return out;
  }

  Future<void> enqueue({
    required String sceneId,
    String? sceneTitle,
    required String text,
    String? intentHint,
  }) async {
    _lastError = null;
    startWatching();
    try {
      await aiEnqueue(
        sceneId: sceneId,
        sceneTitle: sceneTitle,
        text: text,
        intentHint: intentHint,
      );
    } catch (e) {
      _lastError = '$e';
      notifyListeners();
      rethrow;
    }
  }

  Future<String> draftAction({
    required String itemId,
    required String action,
    String? followUp,
  }) async {
    _lastError = null;
    try {
      return await aiDraftAction(
        itemId: itemId,
        action: action,
        followUp: followUp,
      );
    } catch (e) {
      _lastError = '$e';
      notifyListeners();
      rethrow;
    }
  }

  Future<SynapBackend> openDraft(String id) => aiDraftBackend(id);

  @override
  void dispose() {
    _session = null;
    _backend = null;
    _profiles?.cancel();
    _sub?.cancel();
    _sub = null;
    final id = _subId;
    _subId = null;
    if (id != null) {
      aiWatchCancel(BigInt.from(id));
    }
    super.dispose();
  }
}

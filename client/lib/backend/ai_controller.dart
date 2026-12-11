import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:http/http.dart' as http;

import 'ai_bridge.dart';
import 'backend_factory.dart';

/// 单条 AI 执行步骤轨迹（turn / tool_call / tool_result / text / done / error）。
@immutable
class LiveAiStep {
  const LiveAiStep({
    required this.kind,
    required this.title,
    this.detail,
    this.ok,
  });

  factory LiveAiStep.fromJson(Map<String, dynamic> map) => LiveAiStep(
        kind: '${map['kind'] ?? 'step'}',
        title: '${map['title'] ?? ''}',
        detail: map['detail'] as String?,
        ok: map['ok'] as bool?,
      );

  final String kind;
  final String title;
  final String? detail;
  final bool? ok;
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
    this.draftId,
    this.summary,
    this.error,
    this.outputs = const [],
    this.steps = const [],
  });

  factory LiveAiEntry.fromJson(Map<String, dynamic> map) => LiveAiEntry(
        id: '${map['id'] ?? ''}',
        sceneId: '${map['scene_id'] ?? ''}',
        sceneTitle: map['scene_title'] as String?,
        text: '${map['text'] ?? ''}',
        status: '${map['status'] ?? 'pending'}',
        profile: map['profile'] as String?,
        draftId: map['draft_id'] as String?,
        summary: map['summary'] as String?,
        error: map['error'] as String?,
        outputs: [
          for (final o in (map['outputs'] as List? ?? const [])) '$o',
        ],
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
  final String? draftId;
  final String? summary;
  final String? error;
  final List<String> outputs;
  final List<LiveAiStep> steps;

  bool get isVisibleInTerminal => status != 'dismissed';
}

/// 进程内 AI 控制器：连接 `synap-bridge` 的异步队列与实时工具调用流。
class AiController extends ChangeNotifier {
  AiController({bool autoStart = true}) {
    if (autoStart && kBundledBackend) {
      startWatching();
    }
  }

  static int _nextSubId = 1;

  bool _enabled = false;
  String _baseUrl = 'https://api.openai.com/v1';
  String _model = 'gpt-4.1-mini';
  String _sessionApiKey = '';
  bool _hasApiKey = false;
  String? _lastError;
  List<LiveAiEntry> _entries = const [];
  StreamSubscription<String>? _sub;
  int? _subId;

  bool get supported => kBundledBackend;
  bool get enabled => _enabled;
  String get baseUrl => _baseUrl;
  String get model => _model;
  bool get hasApiKey => _hasApiKey;
  bool get isConfigured => _enabled && _hasApiKey && _model.trim().isNotEmpty;
  String? get lastError => _lastError;
  List<LiveAiEntry> get entries => _entries;

  List<LiveAiEntry> entriesForScene(String sceneId) => [
        for (final e in _entries)
          if (e.sceneId == sceneId && e.isVisibleInTerminal) e,
      ];

  void startWatching() {
    if (!kBundledBackend || _sub != null) return;
    final id = _nextSubId++;
    _subId = id;
    _sub = aiWatchStart(BigInt.from(id)).listen(
      (raw) {
        try {
          final decoded = jsonDecode(raw);
          if (decoded is Map<String, dynamic>) {
            _applySnapshot(decoded);
          } else if (decoded is Map) {
            _applySnapshot(decoded.cast<String, dynamic>());
          }
        } catch (_) {}
      },
      onError: (Object e) {
        _lastError = '$e';
        notifyListeners();
      },
    );
  }

  void _applySnapshot(Map<String, dynamic> snap) {
    final cfg = snap['config'];
    if (cfg is Map) {
      _enabled = cfg['enabled'] == true;
      final url = cfg['base_url'];
      if (url is String && url.isNotEmpty) _baseUrl = url;
      final mdl = cfg['model'];
      if (mdl is String && mdl.isNotEmpty) _model = mdl;
      _hasApiKey = cfg['has_api_key'] == true;
    }
    final list = snap['entries'];
    if (list is List) {
      _entries = [
        for (final item in list)
          if (item is Map) LiveAiEntry.fromJson(item.cast<String, dynamic>()),
      ];
    }
    notifyListeners();
  }

  Future<void> configure({
    required bool enabled,
    required String baseUrl,
    required String apiKey,
    required String model,
  }) async {
    _lastError = null;
    final cleanUrl = _normalizeBaseUrl(baseUrl);
    if (apiKey.trim().isNotEmpty) {
      _sessionApiKey = apiKey.trim();
    }
    try {
      final raw = await aiConfigure(
        enabled: enabled,
        baseUrl: cleanUrl,
        apiKey: apiKey.trim(),
        model: model.trim(),
      );
      final decoded = jsonDecode(raw);
      if (decoded is Map) {
        _applySnapshot(decoded.cast<String, dynamic>());
      }
      startWatching();
    } catch (e) {
      _lastError = '$e';
      notifyListeners();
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
    final effectiveKey =
        apiKey.trim().isNotEmpty ? apiKey.trim() : _sessionApiKey;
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

  Future<void> draftAction({
    required String itemId,
    required String action,
    String? followUp,
  }) async {
    _lastError = null;
    try {
      await aiDraftAction(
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

  @override
  void dispose() {
    _sub?.cancel();
    _sub = null;
    final id = _subId;
    if (id != null) {
      aiWatchCancel(BigInt.from(id));
    }
    super.dispose();
  }
}

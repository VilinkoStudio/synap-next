import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:shared_preferences/shared_preferences.dart';

import '../backend/synap_backend.dart';

/// 设备偏好由平台保存。模型服务通过当前库的普通实体与投影读写。
class UiSettings {
  UiSettings(this.preferences);
  final SharedPreferences preferences;

  static Future<UiSettings> open() async =>
      UiSettings(await SharedPreferences.getInstance());

  T? choice<T extends Enum>(String name, List<T> values) =>
      values.asNameMap()[text(name)];

  String? text(String name) => preferences.getString('ui.$name');

  Future<void> setText(String name, String value) async {
    if (!await preferences.setString('ui.$name', value)) {
      throw StateError('保存本机偏好失败');
    }
  }

  static const serviceQuery = {
    'service': {
      'projection': 'synap.settings/model_services',
      'direction': 'forward',
      'window': {'kind': 'page', 'limit': 1},
    },
  };

  // 同时在两个离线设备首次创建时，投影按实体 ID 排序，得到一致的默认服务。
  static String? _serviceId(Map<String, dynamic> frame) {
    if (frame['type'] == 'error') throw StateError('${frame['error']}');
    final rows = frame['results']['service']['rows'] as List;
    return rows.isEmpty ? null : rows.first['value']['id'][r'$ref'] as String;
  }

  static Stream<void> serviceChanges(SynapBackend backend) =>
      backend.watch(serviceQuery).map((frame) {
        _serviceId(frame); // Propagate query errors from either transport.
      });

  static Future<ModelService> readService(SynapBackend backend) async {
    final id = _serviceId(await backend.read(serviceQuery));
    if (id == null) return const ModelService();
    final fields = (await backend.getEntity(id))['fields'] as Map;
    return ModelService(
      url: fields['base_url'] as String,
      model: fields['model'] as String,
      key: fields['api_key'] as String,
    );
  }

  static Future<void> saveService(
    SynapBackend backend,
    String url,
    String model,
    String key,
  ) async {
    final id = _serviceId(await backend.read(serviceQuery));
    final args = {
      'base_url': url,
      'model': model,
      if (key.isNotEmpty) 'api_key': key,
    };
    if (id == null) {
      await backend.createEntity('synap.settings/model_service@1', args);
    } else {
      await backend.callEntity(
        id,
        'synap.settings/ModelService@1',
        'configure',
        args,
      );
    }
  }

  static const decisionQuery = {
    'decision': {
      'projection': 'synap.settings/decision_services',
      'direction': 'forward',
      'window': {'kind': 'page', 'limit': 1},
    },
  };

  static String? _decisionId(Map<String, dynamic> frame) {
    if (frame['type'] == 'error') throw StateError('${frame['error']}');
    final rows = frame['results']['decision']['rows'] as List;
    return rows.isEmpty ? null : rows.first['value']['id'][r'$ref'] as String;
  }

  static Stream<void> decisionChanges(SynapBackend backend) =>
      backend.watch(decisionQuery).map((frame) {
        _decisionId(frame);
      });

  static Future<DecisionService> readDecision(SynapBackend backend) async {
    final id = _decisionId(await backend.read(decisionQuery));
    if (id == null) return const DecisionService();
    final fields = (await backend.getEntity(id))['fields'] as Map;
    return DecisionService(
      endpoint: fields['endpoint'] as String,
      model: fields['model'] as String,
      key: fields['api_key'] as String,
    );
  }

  static Future<void> saveDecision(
    SynapBackend backend,
    String endpoint,
    String model,
    String key,
  ) async {
    final id = _decisionId(await backend.read(decisionQuery));
    final args = {
      'endpoint': endpoint,
      'model': model,
      if (key.isNotEmpty) 'api_key': key,
    };
    if (id == null) {
      await backend.createEntity('synap.settings/decision_service@1', args);
    } else {
      await backend.callEntity(
        id,
        'synap.settings/DecisionService@1',
        'configure',
        args,
      );
    }
  }

  /// 当前传输是否声明可在 main 上 create/call。未声明能力的测试替身保持可写。
  static Future<bool> canWriteMain(
    SynapBackend backend, {
    required bool remoteHttp,
  }) async {
    try {
      final caps = await backend.capabilities();
      final ops = caps['operations'];
      if (ops is! List) return false;
      final host = remoteHttp ? 'http' : 'ffi';
      bool allows(String name) => ops.any(
        (row) =>
            row is Map &&
            row['operation'] == name &&
            row['targets'] is List &&
            (row['targets'] as List).contains('main') &&
            row['hosts'] is List &&
            (row['hosts'] as List).contains(host),
      );
      return allows('create') && allows('call');
    } on UnsupportedError {
      return true;
    } on NoSuchMethodError {
      return true;
    }
  }
}

/// A saved display choice scoped to a projection or entity in the current vault.
class SavedViewChoice extends ValueNotifier<String?> {
  SavedViewChoice() : super(null);
  SynapBackend? _backend;
  String _scope = '';
  StreamSubscription<WatchFrame>? _sub;
  Future<void> _pending = Future.value();

  Map<String, dynamic> get _query => _forScope(_scope);

  static Map<String, dynamic> _forScope(String scope) => {
    'choice': {
      'projection': 'synap.settings/view_preferences',
      'prefix': [scope],
      'window': {'kind': 'page', 'limit': 1},
    },
  };

  static String? _fromFrame(Map<String, dynamic> frame) {
    final rows = frame['results']['choice']['rows'] as List;
    final choice = rows.isEmpty ? '' : rows.first['value']['choice'] as String;
    return choice.isEmpty ? null : choice;
  }

  static Future<String?> readEntity(
    SynapBackend backend,
    Map<String, dynamic> catalog,
    String id,
  ) async {
    final projections = catalog['projections'];
    if (projections is! List ||
        !projections.any(
          (p) => p is Map && p['name'] == 'synap.settings/view_preferences',
        )) {
      return null;
    }
    return _fromFrame(await backend.read(_forScope('entity/$id')));
  }

  void bind(SynapBackend? backend, String scope) {
    if (identical(_backend, backend) && _scope == scope) return;
    _sub?.cancel();
    _backend = backend;
    _scope = scope;
    value = null;
    _sub = backend
        ?.watch(_query)
        .listen(
          (frame) {
            if (frame['type'] != 'snapshot') return;
            value = _fromFrame(frame);
          },
          onError: (Object error) {
            debugPrint('读取视图偏好失败：$error');
          },
        );
  }

  Future<void> select(String? next) {
    final backend = _backend;
    final scope = _scope;
    final query = _query;
    value = next;
    if (backend == null) return Future.value();
    final write = _pending.then((_) async {
      if (!identical(_backend, backend)) return;
      final snap = await backend.read(query);
      if (!identical(_backend, backend)) return;
      final rows = snap['results']['choice']['rows'] as List;
      final args = {'choice': next ?? ''};
      if (rows.isEmpty) {
        await backend.createEntity('synap.settings/view_preference@1', {
          'scope': scope,
          ...args,
        });
      } else {
        final id = rows.first['value']['id'][r'$ref'] as String;
        await backend.callEntity(
          id,
          'synap.settings/ViewPreference@1',
          'select',
          args,
        );
      }
    });
    _pending = write.catchError((Object _) {});
    return write;
  }

  @override
  void dispose() {
    _backend = null;
    _sub?.cancel();
    super.dispose();
  }
}

class ModelService {
  const ModelService({
    this.url = 'https://api.openai.com/v1',
    this.model = 'gpt-4.1-mini',
    this.key = '',
  });
  final String url;
  final String model;
  final String key;
}

/// 库内 Recall 决策评分服务。未配置时保持空值，不借用聊天默认端点。
class DecisionService {
  const DecisionService({this.endpoint = '', this.model = '', this.key = ''});
  final String endpoint;
  final String model;
  final String key;
}

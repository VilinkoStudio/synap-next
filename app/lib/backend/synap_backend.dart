import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:isolate';

import 'package:ffi/ffi.dart';

abstract interface class SynapBackend {
  Future<Map<String, dynamic>> request(Map<String, dynamic> request);
  Future<void> close();
}

@Native<Pointer<Utf8> Function(Pointer<Utf8>)>(
  assetId: 'package:synap/synap_app_bridge',
  symbol: 'synap_request',
)
external Pointer<Utf8> _request(Pointer<Utf8> request);

@Native<Void Function(Pointer<Utf8>)>(
  assetId: 'package:synap/synap_app_bridge',
  symbol: 'synap_free',
)
external void _free(Pointer<Utf8> response);

class BackendException implements Exception {
  const BackendException(this.message);
  final String message;
  @override
  String toString() => message;
}

class NativeSynapBackend implements SynapBackend {
  NativeSynapBackend._(this._isolate, this._port);

  final Isolate _isolate;
  final SendPort _port;
  bool _closed = false;

  static Future<NativeSynapBackend> open(String path) async {
    final ready = ReceivePort();
    final isolate = await Isolate.spawn(_worker, ready.sendPort);
    final port = await ready.first as SendPort;
    final backend = NativeSynapBackend._(isolate, port);
    try {
      await backend.request({'op': 'open', 'path': path});
      return backend;
    } catch (_) {
      isolate.kill(priority: Isolate.immediate);
      rethrow;
    }
  }

  @override
  Future<Map<String, dynamic>> request(Map<String, dynamic> request) async {
    if (_closed) throw const BackendException('数据库已关闭');
    final reply = ReceivePort();
    _port.send((jsonEncode(request), reply.sendPort));
    final response =
        jsonDecode(await reply.first as String) as Map<String, dynamic>;
    if (response.containsKey('error')) {
      throw BackendException(response['error'] as String);
    }
    return response['result'] as Map<String, dynamic>;
  }

  @override
  Future<void> close() async {
    if (_closed) return;
    await request({'op': 'close'});
    _closed = true;
    _isolate.kill(priority: Isolate.immediate);
  }
}

void _worker(SendPort ready) {
  final incoming = ReceivePort();
  ready.send(incoming.sendPort);
  incoming.listen((message) {
    final (source, reply) = message as (String, SendPort);
    final input = source.toNativeUtf8();
    Pointer<Utf8>? output;
    try {
      output = _request(input);
      reply.send(output.toDartString());
    } catch (error) {
      reply.send(jsonEncode({'error': error.toString()}));
    } finally {
      if (output != null) _free(output);
      calloc.free(input);
    }
  });
}

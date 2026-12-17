import 'dart:convert';

import 'package:flutter_secure_storage/flutter_secure_storage.dart';

class AiProvider {
  const AiProvider({
    required this.name,
    required this.baseUrl,
    required this.apiKey,
  });

  factory AiProvider.fromJson(Map<String, dynamic> json) => AiProvider(
    name: json['name'] as String,
    baseUrl: json['baseUrl'] as String,
    apiKey: json['apiKey'] as String? ?? '',
  );

  final String name;
  final String baseUrl;
  final String apiKey;

  Map<String, String> toJson() => {
    'name': name,
    'baseUrl': baseUrl,
    'apiKey': apiKey,
  };
}

class AiProviderStore {
  const AiProviderStore();

  static const _key = 'ai_providers';
  static const _storage = FlutterSecureStorage(
    aOptions: AndroidOptions(resetOnError: false),
  );

  Future<List<AiProvider>> load() async {
    final data = await _storage.read(key: _key);
    if (data == null) return const [];

    final entries = jsonDecode(data) as List<dynamic>;
    return entries
        .map((entry) => AiProvider.fromJson(entry as Map<String, dynamic>))
        .toList();
  }

  Future<void> save(List<AiProvider> providers) =>
      _storage.write(key: _key, value: jsonEncode(providers));
}

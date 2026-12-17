/// Explicit fields keep paths, server addresses and record contents out of reports.
Map<String, dynamic> diagnosticReport({
  required String appVersion,
  required String platform,
  required String mode,
  required bool connected,
  required Map<String, dynamic> status,
  required Map<String, dynamic> catalog,
  Map<String, dynamic> local = const {},
}) => {
  'app_version': appVersion,
  'platform': platform,
  'mode': mode,
  'connected': connected,
  'engine_version': local['engine_version'] ?? status['version'],
  'config_format': local['format'],
  'volume_bytes': local['volume_bytes'],
  'custody': status['custody'],
  'schemas': (catalog['schemas'] as List?)?.length ?? 0,
  'plugins': (catalog['plugins'] as List?)?.length ?? 0,
  'issues': (catalog['issues'] as List?)?.length ?? 0,
};

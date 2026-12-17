import 'package:flutter_rust_bridge_hooks/flutter_rust_bridge_hooks.dart';

void main(List<String> args) async {
  await build(args, (input, output) async {
    // Cargo 的 dep-info 不包含链接配置，变更时也要让 Flutter 重建原生库。
    output.dependencies.add(input.packageRoot.resolve('../.cargo/config.toml'));
    await const FlutterRustBridgeNativeAssetsBuilder(
      cratePath: '../crates/synap-bridge',
      assetName: 'bridge_generated/frb_generated.io.dart',
    ).run(input: input, output: output);
  });
}

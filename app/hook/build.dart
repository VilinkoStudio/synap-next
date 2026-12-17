import 'dart:io';

import 'package:code_assets/code_assets.dart';
import 'package:hooks/hooks.dart';

void main(List<String> args) async {
  await build(args, (input, output) async {
    if (!input.config.buildCodeAssets) return;
    final code = input.config.code;
    final root = input.packageRoot.resolve('../');
    final android = code.targetOS == OS.android;
    final target = switch ((code.targetOS, code.targetArchitecture)) {
      (OS.android, Architecture.arm64) => 'aarch64-linux-android',
      (OS.android, Architecture.x64) => 'x86_64-linux-android',
      (OS.android, Architecture.arm) => 'armv7-linux-androideabi',
      (OS.windows, Architecture.x64) => 'x86_64-pc-windows-msvc',
      (OS.linux, Architecture.x64) => 'x86_64-unknown-linux-gnu',
      (OS.macOS, Architecture.arm64) => 'aarch64-apple-darwin',
      (OS.macOS, Architecture.x64) => 'x86_64-apple-darwin',
      _ => throw UnsupportedError(
        'Rust build target ${code.targetOS}/${code.targetArchitecture}',
      ),
    };
    final environment = <String, String>{};
    final linkArguments = <String>[];
    if (android) {
      final compiler = code.cCompiler?.compiler.toFilePath();
      if (compiler == null) {
        throw StateError('Android NDK compiler is required');
      }
      final bin = File(compiler).parent;
      final triple = target == 'armv7-linux-androideabi'
          ? 'armv7a-linux-androideabi'
          : target;
      final suffix = Platform.isWindows ? '.cmd' : '';
      final linker =
          '${bin.path}/$triple${code.android.targetNdkApi}-clang$suffix';
      final runtime = await Process.run(compiler, [
        '--target=$triple${code.android.targetNdkApi}',
        '--print-libgcc-file-name',
      ]);
      final runtimePath = (runtime.stdout as String).trim();
      if (runtime.exitCode != 0 || !File(runtimePath).existsSync()) {
        throw StateError(
          'Android compiler runtime not found: ${runtime.stderr}',
        );
      }
      // Rust omits the C compiler runtime. LuaJIT needs its cache-flush
      // implementation on ARM, so link the NDK builtins into the final library.
      linkArguments.addAll([
        '-Clink-arg=$runtimePath',
        '-Clink-arg=-Wl,--no-undefined',
      ]);
      environment['CARGO_TARGET_${target.toUpperCase().replaceAll('-', '_')}_LINKER'] =
          linker;
      environment['CC_${target.replaceAll('-', '_')}'] = linker;
      environment['AR_${target.replaceAll('-', '_')}'] =
          '${bin.path}/llvm-ar${Platform.isWindows ? '.exe' : ''}';
      final toolBin = bin.path.replaceAll('\\', '/');
      final executable = Platform.isWindows ? '.exe' : '';
      environment['TARGET_AR'] = '"$toolBin/llvm-ar$executable" rcus';
      environment['TARGET_STRIP'] = '"$toolBin/llvm-strip$executable"';
      if (Platform.isWindows) {
        // LuaJIT's makefile needs a host GCC and POSIX shell on PATH.
        // Invoke clang directly because its .cmd wrapper is not a shell script.
        final compile =
            '"$toolBin/clang.exe" --target=$triple${code.android.targetNdkApi}';
        environment['STATIC_CC'] = compile;
        environment['TARGET_LD'] = compile;
        environment['HOST_CC'] = code.targetArchitecture == Architecture.arm
            ? 'gcc -m32'
            : 'gcc';
      }
    }
    final result = await Process.run(
      'cargo',
      [
        'rustc',
        '--locked',
        '-p',
        'synap-app-bridge',
        '--lib',
        '--target',
        target,
        '--target-dir',
        input.outputDirectory.resolve('target').toFilePath(),
        if (linkArguments.isNotEmpty) ...['--', ...linkArguments],
      ],
      workingDirectory: root.toFilePath(),
      environment: environment,
    );
    if (result.exitCode != 0) {
      throw StateError('Rust build failed\n${result.stdout}\n${result.stderr}');
    }
    final name = code.targetOS == OS.windows
        ? 'synap_app_bridge.dll'
        : code.targetOS == OS.macOS
        ? 'libsynap_app_bridge.dylib'
        : 'libsynap_app_bridge.so';
    output.assets.code.add(
      CodeAsset(
        package: input.packageName,
        name: 'synap_app_bridge',
        linkMode: DynamicLoadingBundled(),
        file: input.outputDirectory.resolve('target/$target/debug/$name'),
      ),
    );
    output.dependencies.addAll([
      root.resolve('Cargo.toml'),
      root.resolve('Cargo.lock'),
      ...Directory.fromUri(root.resolve('crates/'))
          .listSync(recursive: true)
          .whereType<File>()
          .map((file) => file.uri),
    ]);
  });
}

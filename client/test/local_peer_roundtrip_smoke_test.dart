import 'dart:convert';
import 'dart:io';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_secure_storage/flutter_secure_storage.dart';
import 'package:shared_preferences/shared_preferences.dart';
import 'package:synap_client/backend/backend_factory_io.dart';
import 'package:synap_client/backend/ffi_backend.dart';
import 'package:synap_client/backend/vault_maintenance_io.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  test('real authenticated relay: restored vault exchanges divergent writes; local state survives reopen', () async {
    FlutterSecureStorage.setMockInitialValues({});
    SharedPreferences.setMockInitialValues({});
    await initBundledBackend();
    final relay = await Process.start('/data/projects/synap-next/target/release/synap-relay', ['serve','--listen','127.0.0.1:0','--api-key','temporary-fixture']);
    addTearDown(() async {relay.kill(); await relay.exitCode;});
    final addr = (await relay.stdout.transform(utf8.decoder).transform(const LineSplitter()).first).split(' ').last;
    final url='ws://$addr/v1/sync/ws';
    final tmp=await Directory.systemTemp.createTemp('peer-e2e-');
    final one='${tmp.path}/one', two='${tmp.path}/two', snapshot='${tmp.path}/backup';
    var db=FfiBackend(dataDir:one);
    addTearDown(() async { await db.close(); await tmp.delete(recursive:true); });
    Future<void> expectState(String state) async {
      final end=DateTime.now().add(const Duration(seconds:6));
      do {
        await db.syncPeers.refresh();
        if(db.syncPeers.peers.single.state==state) return;
        await Future<void>.delayed(const Duration(milliseconds:50));
      } while(DateTime.now().isBefore(end));
      final peer=db.syncPeers.peers.single;
      fail('expected $state, got ${peer.state}: ${peer.trouble}');
    }
    Future<String> create(String name)=>db.createEntity('synap.settings/view_preference@1',{'scope':'layout/$name','choice':'card'});
    await db.status();
    await maintainVault(one,'backup',argument:snapshot);
    await maintainVault(snapshot,'restore',destination:two);
    final left=await create('left');
    await db.syncPeers.save(url:url,apiKey:'invalid-fixture');
    await expectState('retrying');
    final id=db.syncPeers.peers.single.id;
    await db.syncPeers.save(id:id,url:url,apiKey:'temporary-fixture');
    await expectState('live');
    await db.close();
    db=FfiBackend(dataDir:two);
    await db.status();
    expect(db.syncPeers.peers,isEmpty);
    final right=await create('right');
    await db.syncPeers.save(url:url,apiKey:'temporary-fixture');
    await expectState('live');
    expect((await db.getEntity(left))['fields']['scope'],'layout/left');
    await db.close();
    db=FfiBackend(dataDir:one);
    await db.status();
    await expectState('live');
    expect((await db.getEntity(right))['fields']['scope'],'layout/right');
    await db.syncPeers.setEnabled(id,false);
    await expectState('paused');
    await db.close();
    db=FfiBackend(dataDir:one);
    await db.status();
    await expectState('paused');
    await db.syncPeers.setEnabled(id,true);
    await expectState('live');
    await db.syncPeers.remove(id);
    expect(db.syncPeers.peers,isEmpty);
  });
}

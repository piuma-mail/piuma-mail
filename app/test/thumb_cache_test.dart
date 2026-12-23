import 'dart:async';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/inbox/thumb_cache.dart';

void main() {
  late ThumbCache cache;
  final asked = <String>[];

  Future<Uint8List?> get(String key, [int bytes = 40]) =>
      cache.of(key, () async {
        asked.add(key);
        return bytes == 0 ? null : Uint8List(bytes);
      });

  setUp(() {
    cache = ThumbCache(maxBytes: 100);
    asked.clear();
  });

  test('a preview is asked for once', () async {
    final first = get('a');
    expect(get('a'), same(first), reason: 'even while on its way');
    await first;
    await get('a');
    expect(asked, ['a']);
    expect(cache.bytes, 40);
  });

  test('past its size the one not looked at for longest goes', () async {
    await get('a');
    await get('b');
    await get('a');
    await get('c');
    expect(cache.bytes, 80);
    asked.clear();
    await get('a');
    await get('c');
    expect(asked, isEmpty);
    await get('b');
    expect(asked, ['b']);
  });

  test('it never keeps more than its size, however many are seen', () async {
    for (var i = 0; i < 500; i++) {
      await get('$i', 1 + i % 60);
      expect(cache.bytes, lessThanOrEqualTo(100));
    }
  });

  test('one bigger than all the room is shown and not kept', () async {
    expect((await get('big', 400))!.length, 400);
    expect(cache.bytes, 0);
    await get('big', 400);
    expect(asked, ['big', 'big']);
  });

  test(
    'files without a preview take no room and are not asked again',
    () async {
      expect(await get('none', 0), isNull);
      await get('a');
      await get('b');
      await get('c');
      await get('none', 0);
      expect(asked, ['none', 'a', 'b', 'c']);
    },
  );

  test('one on its way stays, and counts once it is here', () async {
    final slow = Completer<Uint8List?>();
    final image = cache.of('slow', () => slow.future);
    await get('a');
    await get('b');
    await get('c');
    expect(cache.of('slow', () async => null), same(image));
    slow.complete(Uint8List(90));
    await image;
    expect(cache.bytes, 90);
  });

  test('one that fails is asked for again', () async {
    await expectLater(
      cache.of('a', () async => throw StateError('offline')),
      throwsStateError,
    );
    expect((await get('a'))!.length, 40);
    expect(cache.bytes, 40);
  });

  test('a failure from before clear leaves the new one alone', () async {
    final slow = Completer<Uint8List?>();
    final old = expectLater(cache.of('a', () => slow.future), throwsStateError);
    cache.clear();
    await get('a');
    slow.completeError(StateError('offline'));
    await old;
    await get('a');
    expect(asked, ['a']);
    expect(cache.bytes, 40);
  });

  test('one that arrives after clear is not kept', () async {
    final slow = Completer<Uint8List?>();
    final image = cache.of('slow', () => slow.future);
    cache.clear();
    slow.complete(Uint8List(90));
    await image;
    expect(cache.bytes, 0);
  });
}

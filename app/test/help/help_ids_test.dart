import 'dart:convert';
import 'dart:io';

import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/help/help_ids.g.dart';

/// The generated ids against the bundled index (`tools/gen_help.py`).
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  Future<Map<String, dynamic>> index() async =>
      jsonDecode(await rootBundle.loadString('assets/help/index.json'))
          as Map<String, dynamic>;

  test('HelpArticle matches the English articles in index.json', () async {
    final en = (await index())['articles']['en'] as Map<String, dynamic>;
    expect(HelpArticle.values.map((a) => a.id).toList(), en.keys.toList());
  });

  test('every English article is bundled at its path', () async {
    final en = (await index())['articles']['en'] as Map<String, dynamic>;
    for (final MapEntry(:key, :value) in en.entries) {
      final text = await rootBundle.loadString(value['path'] as String);
      expect(text, startsWith('---\nid: $key\n'), reason: key);
    }
  });

  test('fromId finds an article by its id and nothing else', () {
    for (final a in HelpArticle.values) {
      expect(HelpArticle.fromId(a.id), a);
    }
    expect(HelpArticle.fromId('signin'), isNull);
    expect(HelpArticle.fromId(''), isNull);
  });

  test('PiumaTarget is the allowlist in tools/help_targets.json', () {
    final json = jsonDecode(
      File('../tools/help_targets.json').readAsStringSync(),
    ) as Map<String, dynamic>;
    final targets = (json['targets'] as Map<String, dynamic>).keys.toList()
      ..sort();
    expect(PiumaTarget.values.map((t) => t.path).toList(), targets);
    for (final t in PiumaTarget.values) {
      expect(PiumaTarget.parse('piuma:${t.path}'), t);
      expect(PiumaTarget.parse(t.path), isNull);
    }
    expect(PiumaTarget.parse('piuma:settings'), isNull);
    expect(PiumaTarget.parse('piuma:settings/accounts/x'), isNull);
  });
}

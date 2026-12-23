import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/inbox/message_body.dart';
import 'package:piuma_mail/inbox/original_view.dart';
import 'package:webview_flutter/webview_flutter.dart';
import 'package:webview_flutter_android/webview_flutter_android.dart';
import 'package:webview_flutter_wkwebview/webview_flutter_wkwebview.dart';

class _Android extends Fake implements AndroidWebViewController {
  final set = <String, bool>{};

  @override
  Future<void> setUseWideViewPort(bool use) async => set['wide'] = use;

  @override
  Future<void> setAllowFileAccess(bool allow) async => set['files'] = allow;

  @override
  Future<void> setAllowContentAccess(bool enabled) async =>
      set['content'] = enabled;
}

class _WebKit extends Fake implements WebKitWebViewController {
  final set = <String, bool>{};

  @override
  Future<void> setAllowsLinkPreview(bool allow) async => set['preview'] = allow;
}

void main() {
  test('on Android an email reads no file and no app content', () {
    final platform = _Android();
    paperController(WebViewController.fromPlatform(platform));
    expect(platform.set, {'wide': true, 'files': false, 'content': false});
  });

  test('on an iPhone and a Mac a link held down loads no preview', () {
    final platform = _WebKit();
    paperController(WebViewController.fromPlatform(platform));
    expect(platform.set, {'preview': false});
  });

  test('the question names the address a text shows, not the sentence', () {
    expect(shownAddress(' www.bank.example '), 'www.bank.example');
    expect(
      shownAddress('Hi. Visit https://bank.example/x today'),
      'https://bank.example/x',
    );
    expect(shownAddress('v1.2 is on www.bank.example'), 'www.bank.example');
    expect(shownAddress('bank.example \u2192'), 'bank.example');
    expect(shownAddress('Sign in'), 'Sign in');
  });
}

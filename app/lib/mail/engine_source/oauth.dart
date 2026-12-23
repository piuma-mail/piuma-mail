part of '../engine_source.dart';

/// Signing in on a provider's own page.
mixin _EngineOAuth on _EngineState, _EngineSync {
  @override
  List<OAuthProviderInfo> get oauthProviders => [
    for (final p in oauth.oauthProviders())
      OAuthProviderInfo(
        id: p.id,
        name: p.name,
        builtIn: p.builtIn,
        appPasswords: p.appPasswords,
        hasTenant: p.hasTenant,
        ownClient: p.ownClient,
      ),
  ];

  @override
  String? accountOAuth(int accountId) {
    try {
      return oauth.accountOauth(accountId: accountId);
    } catch (_) {
      return null;
    }
  }

  static oauth.OAuthClient? _client(OAuthClientConfig? c) => c == null
      ? null
      : oauth.OAuthClient(
          clientId: c.clientId,
          clientSecret: c.clientSecret,
          tenant: c.tenant,
        );

  @override
  Future<MailAccount> addOAuthAccount({
    required String provider,
    required String name,
    required String email,
    String senderName = '',
    required Color color,
    OAuthClientConfig? client,
  }) async {
    try {
      final url = await oauth.beginOauth(
        provider: provider,
        email: email,
        client: _client(client),
      );
      await _openSignInPage(url);
      final a = await oauth.addOauthAccount(
        provider: provider,
        name: name,
        email: email,
        senderName: senderName,
        color: _hex(color),
      );
      await _keepNewSecrets();
      _reloadAccounts();
      startSync();
      return MailAccount(
        id: a.id,
        name: a.name,
        email: a.email,
        color: _parseColor(a.color),
        senderName: a.senderName,
      );
    } on engine.EngineError catch (e) {
      throw _signInError(e);
    }
  }

  @override
  Future<void> signInAgainOAuth(
    int accountId, {
    OAuthClientConfig? client,
  }) async {
    final provider = accountOAuth(accountId);
    final account = accounts.where((a) => a.id == accountId).firstOrNull;
    if (provider == null || account == null) {
      throw const AddAccountException(AddAccountError.other);
    }
    try {
      final servers = acc.accountServers(accountId: accountId);
      final url = await oauth.beginOauth(
        provider: provider,
        email: servers.username.isEmpty ? account.email : servers.username,
        client: _client(client),
      );
      await _openSignInPage(url);
      await oauth.signInAgainOauth(accountId: accountId);
      await _keepNewSecrets();
    } on engine.EngineError catch (e) {
      throw _signInError(e);
    }
    _failed.remove(accountId);
    _failedSince.remove(accountId);
    _certificateFailed.remove(accountId);
    _updateStatus();
  }

  @override
  void cancelOAuth() {
    if (_apple) {
      _appleSignIn.cancel();
    } else {
      oauth.cancelOauth();
    }
  }
}

bool get _apple => Platform.isMacOS || Platform.isIOS;

final _appleSignIn = AppleSignIn(
  deliver: (address) => oauth.deliverOauthRedirect(url: address),
  cancelEngine: oauth.cancelOauth,
);

/// The provider's page in the system browser: Custom Tabs on Android, the
/// system's sign-in sheet on iOS and macOS (done once the person signed
/// in), the default browser elsewhere; never a web view of the app's own.
Future<void> _openSignInPage(String url) async {
  if (_apple) return _appleSignIn.open(url);
  final opened = await launchUrl(
    Uri.parse(url),
    mode: Platform.isAndroid
        ? LaunchMode.inAppBrowserView
        : LaunchMode.externalApplication,
  );
  if (!opened) {
    oauth.cancelOauth();
    throw const AddAccountException(AddAccountError.signInCancelled);
  }
}

part of '../engine_source.dart';

/// The room mail takes, on this device and on the server.
mixin _EngineStorage on MailSource {
  @override
  Future<StorageUse> storage() async => _storage(await store.storageInfo());

  @override
  Future<void> setKeepDays(int? days) => store.setKeepDays(days: days);

  @override
  Future<StorageUse> clearCachedMail(int accountId) async {
    try {
      return _storage(await store.clearCachedMail(accountId: accountId));
    } on engine.EngineError catch (e) {
      if (e.kind != engine.ErrorKind.diskFull) rethrow;
      throw NoRoomToShrink(await storage());
    }
  }

  static StorageUse _storage(store.StorageInfo s) => StorageUse(
    totalBytes: s.totalBytes,
    backupBytes: s.backupBytes,
    keepDays: s.keepDays,
    accounts: [
      for (final a in s.accounts)
        AccountStorage(
          accountId: a.accountId,
          messages: a.messages,
          cachedBytes: a.cachedBytes,
        ),
    ],
  );

  static MailQuota? _quota(mbx.QuotaInfo? q) =>
      q == null ? null : MailQuota(q.used.toInt(), q.limit.toInt());

  @override
  MailQuota? quota(int accountId) {
    try {
      return _quota(mbx.accountQuota(accountId: accountId));
    } catch (_) {
      return null;
    }
  }

  @override
  Future<MailQuota?> refreshQuota(int accountId) async =>
      _quota(await mbx.refreshQuota(accountId: accountId));
}

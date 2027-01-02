part of '../engine_source.dart';

/// Away messages.
mixin _EngineAway on _EngineState {
  static String? _day(DateTime? d) => d == null
      ? null
      : '${d.year.toString().padLeft(4, '0')}-'
            '${d.month.toString().padLeft(2, '0')}-'
            '${d.day.toString().padLeft(2, '0')}';

  static DateTime? _parseDay(String? s) {
    final d = s == null ? null : DateTime.tryParse(s);
    return d == null ? null : DateTime(d.year, d.month, d.day);
  }

  @override
  Future<AwayMessage?> awayMessage(int accountId) async {
    try {
      final m = await away.awayMessage(
        accountId: accountId,
        utcOffsetMinutes: DateTime.now().timeZoneOffset.inMinutes,
      );
      if (m == null) return null;
      return AwayMessage(
        on: m.enabled,
        start: _parseDay(m.start),
        end: _parseDay(m.end),
        subject: m.subject,
        body: m.body,
      );
    } on engine.EngineError catch (e) {
      if (e.kind == engine.ErrorKind.unreachable) {
        throw const AwayUnreachableException();
      }
      // Null is only for a server that takes none.
      rethrow;
    }
  }

  @override
  Future<AwaySaved> setAwayMessage(int accountId, AwayMessage message) async {
    final saved = await away.setAwayMessage(
      accountId: accountId,
      message: away.AwayMessageInfo(
        enabled: message.on,
        start: _day(message.start),
        end: _day(message.end),
        subject: message.subject,
        body: message.body,
      ),
      utcOffsetMinutes: DateTime.now().timeZoneOffset.inMinutes,
    );
    _changes.add(null);
    return switch (saved) {
      away.AwaySaved.saved => AwaySaved.saved,
      away.AwaySaved.otherFilters => AwaySaved.otherFilters,
      away.AwaySaved.unsupported => AwaySaved.unsupported,
    };
  }

  @override
  Future<void> turnOffAwayMessage(int accountId) async {
    await away.turnOffAwayMessage(accountId: accountId);
    _changes.add(null);
  }

  @override
  List<AwayLine> awayLines() {
    try {
      return [
        for (final l in away.awayLines())
          AwayLine(l.accountId.toInt(), end: _parseDay(l.end)),
      ];
    } on engine.EngineError {
      return const [];
    }
  }
}

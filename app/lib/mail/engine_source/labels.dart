part of '../engine_source.dart';

/// Labels, and the messages that carry them.
mixin _EngineLabels on _EngineState {
  @override
  Future<List<MailLabel>> labels() async => [
    for (final l in await lbl.labels())
      MailLabel(
        id: l.id,
        name: l.name,
        color: l.color,
        keyword: l.keyword,
        count: l.count,
      ),
  ];

  @override
  Future<MailLabel> addLabel(String name, {String color = ''}) async {
    final l = await lbl.addLabel(name: name, color: color);
    _changes.add(null);
    return MailLabel(
      id: l.id,
      name: l.name,
      color: l.color,
      keyword: l.keyword,
    );
  }

  @override
  Future<void> updateLabel(int id, String name, String color) async {
    await lbl.updateLabel(id: id, name: name, color: color);
    _changes.add(null);
  }

  @override
  Future<void> removeLabel(int id) async {
    await lbl.removeLabel(id: id);
    _changes.add(null);
  }

  @override
  Future<void> setLabel(List<MailRow> rows, String keyword, bool add) async {
    final sent = lbl.setLabel(
      messages: _refs(rows),
      keyword: keyword,
      add: add,
    );
    // Here at once; the servers hear of it after.
    _changes.add(null);
    await sent;
    _changes.add(null);
  }

  @override
  Future<List<MailRow>> labelled(String keyword) async => [
    for (final r in await lbl.labelled(keyword: keyword)) _row(r),
  ];

  @override
  Future<int> labelledCount(String keyword) =>
      lbl.labelledCount(keyword: keyword);

  @override
  bool labelsLocal(int accountId) => lbl.labelsLocal(accountId: accountId);
}

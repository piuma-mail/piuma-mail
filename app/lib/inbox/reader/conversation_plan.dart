part of '../reader.dart';

/// Who wrote a conversation and when, and which of its messages show.
extension _ConversationPlan on _ReaderState {
  bool _mine(MailRow row) =>
      widget.source.accounts.any((a) => a.email == row.fromEmail);

  /// The sender, or "You".
  String _name(MailRow row, AppLocalizations l) =>
      _mine(row) ? l.youName : row.sender;

  /// "09:42", "Yesterday 17:20", "Oct 2": when, in a closed message.
  String _shortWhen(AppLocalizations l, DateTime t, String locale) {
    final now = widget.now();
    final days = DateTime(
      now.year,
      now.month,
      now.day,
    ).difference(DateTime(t.year, t.month, t.day)).inDays;
    final time = DateFormat.Hm(locale).format(t);
    if (days == 0) return time;
    if (days == 1) return l.yesterdayAt(time);
    return DateFormat.MMMd(locale).format(t);
  }

  /// "Sara, Luca, you": who wrote, in order, the person last.
  String _people(List<MailRow> messages, AppLocalizations l) {
    final names = <String>[];
    final seen = <String>{};
    var me = false;
    for (final m in messages) {
      if (_mine(m)) {
        me = true;
      } else if (seen.add(m.fromEmail)) {
        names.add(
          m.fromName.isNotEmpty
              ? m.fromName.split(' ').first
              : m.fromEmail.split('@').first,
        );
      }
    }
    return [...names, if (me) l.you].join(', ');
  }

  /// What the conversation shows: the first two messages, the last two,
  /// every unread one and the one just before them, and the one that was
  /// opened (from search, say); runs of two or more read messages in
  /// between fold into "6 read messages". Unread messages, the last one
  /// and the one opened start open.
  List<_Entry> _plan(List<MailRow> m) {
    final n = m.length;
    final firstUnread = m.indexWhere((r) => !r.seen);
    final picked = m.indexWhere((r) => r.key == widget.row?.key);
    final keep = <int>{0, 1, n - 2, n - 1, if (picked >= 0) picked};
    for (var i = 0; i < n; i++) {
      if (!m[i].seen) keep.add(i);
    }
    if (firstUnread > 0) keep.add(firstUnread - 1);
    final out = <_Entry>[];
    void show(int i) {
      if (i == firstUnread && i > 0) {
        out.add(_NewDivider(m.where((r) => !r.seen).length));
      }
      final row = m[i];
      out.add(
        _Shown(
          row,
          _opened[row.key] ?? (!row.seen || i == n - 1 || i == picked),
        ),
      );
    }

    var i = 0;
    while (i < n) {
      if (_showAll || keep.contains(i)) {
        show(i++);
        continue;
      }
      var j = i;
      while (j < n && !keep.contains(j)) {
        j++;
      }
      if (j - i >= 2) {
        out.add(_Folded(m.sublist(i, j)));
      } else {
        show(i);
      }
      i = j;
    }
    return out;
  }
}

sealed class _Entry {}

class _Shown extends _Entry {
  _Shown(this.row, this.open);
  final MailRow row;
  final bool open;
}

class _Folded extends _Entry {
  _Folded(this.rows);
  final List<MailRow> rows;
}

class _NewDivider extends _Entry {
  _NewDivider(this.count);
  final int count;
}

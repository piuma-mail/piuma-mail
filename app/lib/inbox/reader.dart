import 'dart:async';

import 'package:flutter/foundation.dart'
    show SynchronousFuture, TargetPlatform, defaultTargetPlatform, setEquals;
import 'package:flutter/material.dart';
import 'package:flutter/scheduler.dart' show SchedulerBinding, SchedulerPhase;
import 'package:flutter/services.dart'
    show HardwareKeyboard, KeyDownEvent, KeyEvent, LogicalKeyboardKey;
import 'package:intl/intl.dart';

import 'civil_date.dart';
import '../feedback/report_context.dart';
import '../compose/remind_me.dart';
import '../design/icons.dart';
import '../design/look.dart';
import '../design/motion.dart';
import '../design/theme.dart';
import '../design/tokens.g.dart';
import '../l10n/app_localizations.dart';
import '../mail/mail_source.dart';
import '../mail/translator.dart';
import '../widgets/attachment_chip.dart';
import '../widgets/dialog.dart';
import '../widgets/links.dart';
import 'labels.dart';
import 'pictures.dart';
import 'attach_preview.dart';
import 'found_date.dart';
import 'inbox_screen.dart' show phoneWidth;
import 'invite_card.dart';
import 'message_body.dart';
import 'images_bar.dart';
import 'original_view.dart';
import 'print.dart';
import 'recipients_line.dart';
import 'translate_parts.dart';
import 'message_list.dart' show initials;
import '../widgets/link_target.dart';
import 'risky_file.dart';
import 'message_asks.dart';
import 'sender_warning.dart';
import '../lock/app_lock.dart' show AppLock;
import '../widgets/bidi.dart';

part 'reader/conversation.dart';
part 'reader/conversation_plan.dart';
part 'reader/in_short.dart';
part 'reader/message_view.dart';
part 'reader/none_selected.dart';
part 'reader/pane.dart';
part 'reader/pane_state.dart';
part 'reader/phone_bar.dart';
part 'reader/printing.dart';
part 'reader/quick_reply.dart';
part 'reader/sender_line.dart';
part 'reader/tablet_bar.dart';
part 'reader/toolbar.dart';
part 'reader/toolbar_buttons.dart';

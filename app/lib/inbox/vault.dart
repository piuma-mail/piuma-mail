import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:intl/intl.dart';

import '../design/icons.dart';
import '../design/motion.dart';
import '../design/theme.dart';
import '../design/tokens.g.dart';
import '../l10n/app_localizations.dart';
import '../mail/mail_source.dart';
import '../widgets/links.dart';
import '../widgets/load_failed.dart';
import 'account_data.dart';
import 'message_body.dart' show openLink;
import 'vault_view.dart';
import 'risky_file.dart';
import '../widgets/bidi.dart';

export 'vault_view.dart';

part 'vault/board.dart';
part 'vault/buttons.dart';
part 'vault/card_parts.dart';
part 'vault/cards_state.dart';
part 'vault/format.dart';
part 'vault/needs.dart';
part 'vault/parcels.dart';
part 'vault/phone.dart';
part 'vault/rows.dart';
part 'vault/spending.dart';
part 'vault/tiles.dart';
part 'vault/travel.dart';

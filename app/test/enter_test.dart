import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:piuma_mail/design/motion.dart';

/// Counts how many times it was built from scratch.
class _Kept extends StatefulWidget {
  const _Kept(this.log);
  final List<String> log;

  @override
  State<_Kept> createState() => _KeptState();
}

class _KeptState extends State<_Kept> {
  @override
  void initState() {
    super.initState();
    widget.log.add('born');
  }

  @override
  void dispose() {
    widget.log.add('gone');
    super.dispose();
  }

  @override
  Widget build(BuildContext context) => const TextField();
}

void main() {
  for (final still in [false, true]) {
    testWidgets('what enters keeps its state when the entrance ends'
        '${still ? ', with reduce motion' : ''}', (tester) async {
      final log = <String>[];
      await tester.pumpWidget(
        MediaQuery(
          data: MediaQueryData(disableAnimations: still),
          child: MaterialApp(
            home: Material(child: PiumaEnter(child: _Kept(log))),
          ),
        ),
      );
      await tester.pump(const Duration(milliseconds: 50));
      await tester.enterText(find.byType(TextField), 'typed on the way in');
      expect(tester.getTopLeft(find.byType(_Kept)).dy, still ? 0 : isPositive);
      final state = tester.state(find.byType(_Kept));
      await tester.pumpAndSettle();
      expect(tester.state(find.byType(_Kept)), same(state));
      expect(find.text('typed on the way in'), findsOneWidget);
      expect(log, ['born']);
      // In place.
      expect(tester.getTopLeft(find.byType(_Kept)), Offset.zero);
    });
  }
}

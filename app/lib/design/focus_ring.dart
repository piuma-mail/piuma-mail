import 'package:flutter/rendering.dart';
import 'package:flutter/widgets.dart';

import 'theme.dart';
import 'tokens.g.dart';

/// The ring around what the keyboard is on ([PiumaFocusRing]). It takes no
/// room and follows the corners of what it goes around. Where something
/// would cut it off (a row of a card, the edge of a list) it is drawn
/// inside, on a line of the surface's color so it shows on any fill.
class FocusRing extends SingleChildRenderObjectWidget {
  const FocusRing({super.key, required this.show, super.child});

  final bool show;

  @override
  RenderObject createRenderObject(BuildContext context) {
    final c = PiumaTheme.of(context);
    return RenderFocusRing(
      show: show,
      color: c.focus,
      surface: c.surface,
      direction: Directionality.of(context),
    );
  }

  @override
  void updateRenderObject(BuildContext context, RenderFocusRing renderObject) {
    final c = PiumaTheme.of(context);
    renderObject.set(
      show: show,
      color: c.focus,
      surface: c.surface,
      direction: Directionality.of(context),
    );
  }
}

class RenderFocusRing extends RenderProxyBox {
  RenderFocusRing({
    required this._show,
    required this._color,
    required this._surface,
    required this._direction,
  });

  bool _show;
  Color _color, _surface;
  TextDirection _direction;

  /// Whether the ring is drawn, for tests.
  bool get show => _show;

  void set({
    required bool show,
    required Color color,
    required Color surface,
    required TextDirection direction,
  }) {
    final same =
        show == _show &&
        color == _color &&
        surface == _surface &&
        direction == _direction;
    if (same) return;
    _show = show;
    _color = color;
    _surface = surface;
    _direction = direction;
    markNeedsPaint();
  }

  /// The corners of the box drawn right under, as large as this one; the
  /// design system's button corners for bare text and icons.
  BorderRadius get _corners {
    RenderObject? at = child;
    while (at is RenderBox && at.size == size) {
      if (at is RenderDecoratedBox) {
        final d = at.decoration;
        if (d is BoxDecoration) {
          if (d.shape == BoxShape.circle) {
            return BorderRadius.circular(size.shortestSide / 2);
          }
          if (d.borderRadius case final r?) return r.resolve(_direction);
        }
      }
      RenderObject? only;
      var children = 0;
      at.visitChildren((c) {
        only = c;
        children++;
      });
      at = children == 1 ? only : null;
    }
    return BorderRadius.circular(PiumaRadius.field);
  }

  /// Whether every clip above leaves [area], in this box's coordinates,
  /// whole.
  bool _fits(Rect area) {
    RenderObject at = this;
    for (var up = at.parent; up != null; up = up.parent) {
      if (up.describeApproximatePaintClip(at) case final clip?) {
        final shown = MatrixUtils.transformRect(getTransformTo(up), area);
        // Half a pixel of slack, for rounding in the transforms.
        final within =
            clip.left - 0.5 <= shown.left &&
            clip.top - 0.5 <= shown.top &&
            clip.right + 0.5 >= shown.right &&
            clip.bottom + 0.5 >= shown.bottom;
        if (!within) return false;
      }
      at = up;
    }
    return true;
  }

  @override
  void paint(PaintingContext context, Offset offset) {
    super.paint(context, offset);
    if (!_show || size.isEmpty) return;
    const width = PiumaFocusRing.width, gap = PiumaFocusRing.gap;
    void line(double out, Color color) {
      final box = (Offset.zero & size).inflate(out - width / 2);
      // Too small to hold a line inside it.
      if (box.width <= 0 || box.height <= 0) return;
      final corners = _corners;
      Radius at(Radius r) => Radius.circular(
        (r.x + out - width / 2).clamp(0, box.shortestSide / 2),
      );
      context.canvas.drawRRect(
        RRect.fromRectAndCorners(
          box.shift(offset),
          topLeft: at(corners.topLeft),
          topRight: at(corners.topRight),
          bottomLeft: at(corners.bottomLeft),
          bottomRight: at(corners.bottomRight),
        ),
        Paint()
          ..style = PaintingStyle.stroke
          ..strokeWidth = width
          ..color = color,
      );
    }

    if (_fits((Offset.zero & size).inflate(gap + width))) {
      line(gap + width, _color);
    } else {
      line(-width, _surface);
      line(0, _color);
    }
  }
}

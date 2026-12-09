#!/usr/bin/env python3
"""Print the owner of the _NET_WM_CM_S<screen> selection.

xprop -root cannot answer this: the compositor manager is a selection, not a
root window property. Exit status is 0 when a compositor owns the selection,
1 when the selection is unowned, and 2 on error.

Usage: x-cm-owner.py [DISPLAY]
"""

import sys

try:
    from Xlib import display
except ImportError:  # pragma: no cover - environment problem, not a logic path
    print("x-cm-owner: python-xlib is not installed", file=sys.stderr)
    sys.exit(2)


def main() -> int:
    display_name = sys.argv[1] if len(sys.argv) > 1 else None
    try:
        dpy = display.Display(display_name)
        screen = dpy.get_default_screen()
        atom = dpy.intern_atom("_NET_WM_CM_S%d" % screen)
        owner = dpy.get_selection_owner(atom)
    except Exception as exc:  # X connection / protocol errors
        print("x-cm-owner: %s" % exc, file=sys.stderr)
        return 2

    if owner is None or owner == 0 or getattr(owner, "id", 0) == 0:
        print("none")
        return 1
    print("0x%08x" % owner.id)
    return 0


if __name__ == "__main__":
    sys.exit(main())

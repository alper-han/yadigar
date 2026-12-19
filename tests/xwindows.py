"""Window state for isolated X servers without a desktop window manager."""

import os
import sys

from Xlib import X, display, error


def connect():
    if os.environ['HOME'] != os.environ['TEST_ROOT'] + '/home':
        raise RuntimeError('not an isolated test session')
    return display.Display()


def windows(root):
    for window in root.query_tree().children:
        try:
            attrs = window.get_attributes()
            if attrs.map_state == X.IsViewable and attrs.win_class == X.InputOutput:
                yield window
        except error.BadWindow:
            continue  # A transient closed between the tree and attribute replies.


def panel(root):
    for window in windows(root):
        try:
            if window.get_wm_name() == 'Yadigar':
                return window
            # Weston reparents Xwayland clients under a decoration window.
            child = panel(window)
            if child is not None:
                return child
        except error.BadWindow:
            continue
    return None


if __name__ == '__main__':
    server = connect()
    root = server.screen().root
    action = sys.argv[1]
    if action == 'ready':
        if not server.has_extension('XTEST'):
            sys.exit('XTEST unavailable')
    elif action == 'panel':
        window = panel(root)
        if window is not None:
            origin = root.translate_coords(window, 0, 0)
            print(window.id, origin.x, origin.y)
    elif action == 'popup':
        visible = list(windows(root))
        if len(visible) > 1 and visible[-1].id != int(sys.argv[2]):
            print(visible[-1].id)
    elif action == 'focus':
        if len(sys.argv) == 2:
            # The nested compositor owns the only output on the parent Xvfb.
            visible = list(windows(root))
            if len(visible) != 1:
                sys.exit(1)
            window = visible[0]
        else:
            window = server.create_resource_object('window', int(sys.argv[2]))
        window.set_input_focus(X.RevertToParent, X.CurrentTime)
        if server.get_input_focus().focus != window:
            sys.exit(1)
    else:
        sys.exit('unknown window query')

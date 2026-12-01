        // GTK settles the divider where it was put once it lays the row
        // out: the search box keeps its width, which is no drag, and
        // saving it would change the settings, which draws every window's
        // Home page again.
        if width == state.wanted.get() {
            return;
        }

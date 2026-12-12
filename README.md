# Niri Exposé

A window picker across workspaces. [Upstream Niri](https://github.com/niri-wm/niri) · [Original Exposé fork by rywby-dot](https://github.com/rywby-dot/niri)

![Niri Exposé at 2× scale in dark mode with Text Editor, a terminal, Calendar, and Nautilus open to the project folder](docs/wiki/img/expose.png)

```kdl
// Add these shortcuts to the binds block in config.kdl.
binds {
    Mod+E repeat=false { toggle-expose; } // Current monitor
    Mod+Shift+S repeat=false { toggle-expose-all-outputs; } // All monitors
}
```

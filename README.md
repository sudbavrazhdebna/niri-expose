# Niri Exposé

A window picker across workspaces. [Upstream Niri](https://github.com/niri-wm/niri) · [Original Exposé fork by rywby-dot](https://github.com/rywby-dot/niri)

![Niri Exposé showing Firefox, Text Editor, Terminal, and Calculator from three workspaces](docs/wiki/img/expose.png)

```kdl
// Add these shortcuts to the binds block in config.kdl.
binds {
    Mod+E repeat=false { toggle-expose; } // Current monitor
    Mod+Shift+S repeat=false { toggle-expose-all-outputs; } // All monitors
}
```

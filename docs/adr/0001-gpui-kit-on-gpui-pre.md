# Build the UI on GPUI Kit (gpui-pre) rather than bare upstream GPUI

The app uses `gpui-kit` 0.13, which pins the `gpui-pre` 0.3.x engine and adds `gpui-component` (virtual lists and tables, inputs, sliders, popovers, a title bar wired to Windows caption hit-testing, and a theme system). A font manager needs most of those controls on day one, and the design-atlas Windows/Mica recipes (a transparent `RootPlugin` over `MicaBackdrop`, shadow-free menus) were run on this same line. The cost is lock-in to the `gpui-pre` release train instead of the standalone `gpui` 0.3.0 crate.

## Considered Options

- **Upstream `gpui` 0.3.0 alone**: fewest dependencies and the official crate, but every input, slider, menu and virtualised grid would be self-drawn before the first real feature.

## Consequences

- Theme colours flow one way: `crates/app/src/theme.rs` tokens are mapped into the gpui-kit `Theme` in one place. Never keep a parallel token set or restyle components ad hoc.
- Library menus (`.dropdown_menu(`) and string tooltips hard-code shadows that halo over dark Mica; they are banned by the style guard until replaced by self-drawn, shadow-free versions.
- Upgrading `gpui-kit` means re-probing the resolved `gpui-pre*` sources (`cargo metadata`) before trusting any API.

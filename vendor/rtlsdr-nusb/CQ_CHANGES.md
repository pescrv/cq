# Changes to rtlsdr-nusb 0.3.1 in this repository

Copy of the crates.io release (Apache-2.0, <https://github.com/bastibl/rtlsdr-nusb>), modified by
the CQ project to support the RTL-SDR Blog V4 Lite (USB strings `RTLSDRBlog` / `Blog V4L`, R820T
tuner). Drop this copy once an upstream release supports that model.

- `discovery.rs`, `device.rs`, `session.rs`: detect the model; `DeviceInfo::rtl_sdr_blog_v4_lite`.
- `rtl2832u.rs`: allow tuning below 28.8 MHz without direct sampling; require an R820T.
- `tuners/mod.rs`: 28.8 MHz upconversion below 28.8 MHz; above it GPIO 5 high and tuner register
  0x05 bits 5-6 clear, at or below it GPIO 5 low, those bits set and the tracking filter bypassed;
  PLL VCO power reference 1 instead of 2.

The register and GPIO values are the ones the `rtl-sdr-blog` driver
(<https://github.com/rtlsdrblog/rtl-sdr-blog>, commit `81c394d`, GPL-2.0-or-later) uses for this
model. They were reimplemented here; none of its code was copied.

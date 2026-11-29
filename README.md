# Meridian TDoA

Meridian estimates where a radio signal came from by measuring the **time difference of arrival** (TDoA) between synchronized software-defined radios (SDRs). Open a reception to see which receivers heard it and which parts of the world fit their measurements.

**[Open the live map](https://meridian.145500.xyz/)** · [Try the recorded example](#quick-start) · [Field measurements](docs/VALIDATION.md)

<picture>
  <source media="(max-width: 600px)" srcset="docs/images/dcf77-replay-mobile.png">
  <img src="docs/images/dcf77-replay.png" alt="Meridian showing three receivers and the dashed outline of Region A for DCF77. The result panel offers both Region A and Region B.">
</picture>

*Three receivers recorded the German DCF77 time signal on 13 August 2020. The green dots mark the receivers. The dashed outline shows Region A in central Europe. The same timings also fit Region B in the South Pacific.* [Recording credits](THIRD_PARTY.md)

## Read the map

After transmitting FT8 on a monitored band, search the live map for your callsign. If your message was heard within the selected time window, open the observation to see which receivers picked it up. You can also search by frequency.

- **Located emitters** have a unique bounded estimate supported by at least four synchronized receivers. The outline shows the model’s 95% uncertainty region. Repeated fixes can form a track.
- **Ambiguous observations** have one or more candidate regions. Select **Region A** or **Region B** to inspect each one, or **Show all regions** to see them together. Three receivers can produce useful candidates while leaving the position undetermined.
- **Heard without a region** means receivers detected the signal and the available timings could not bound its location. Open the observation to see which receivers contributed.

For FT8, Meridian uses the waveform of the decoded message to measure its arrival at each receiver. For DCF77, it checks the time signal’s phase code. Each observation includes the receiver evidence and measured delays.

## Quick start

To explore the example on your own computer, install Rust 1.100.0 and a C compiler, then run the following in a terminal.

```sh
git clone https://github.com/s1lviu/meridian-tdoa.git
cd meridian-tdoa
MERIDIAN_DIRECTORY_OFFLINE=1 cargo run --locked
```

The default configuration leaves live capture off, and this command skips receiver-directory refreshes. Open the bundled recording. Select **Show receiver extent** for the view above, then **Region B** to see the alternative. [Open the DCF77 recording on localhost](http://localhost:3000/?observation=dcf77-20200813)

To collect new observations, the production profile monitors DCF77, five amateur FT8 bands and selected LF, MF and HF channels. It respects public KiwiSDR operators’ access policies and per-receiver time budgets. [Run the live monitor](docs/PRODUCTION.md) · [Self-host with Docker](docs/HOSTING.md#own-server-behind-apache)

## What it locates, and how well

These are results from the field tests on **27 November 2026**. Known transmitter positions and grid squares sent in FT8 messages enter the comparison only after Meridian has produced its estimate.

| Signal | Measured result |
| --- | --- |
| DCF77 time broadcast, 77.5 kHz | Four receivers gave 32 fixes. The median error was **10.5 km**, and all 32 model regions contained the published transmitter position. |
| Amateur FT8, 40 m | Sixteen captures yielded 595 decoded observations. Two gave unique fixes, **194 km** and **274 km** from the centres of the grid squares sent by the stations. |

Ionospheric propagation on shortwave can make a region hundreds of kilometres wide. The validation report also covers signals heard on monitored channels, including two four-receiver observations at 648 kHz. [Method, field results and limitations](docs/VALIDATION.md)

## Any SDR

You can contribute timestamped recordings from a GNSS-disciplined receiver or send arrival-time measurements from your own nodes. Meridian can synchronize free-running nodes using shared reference signals. Audio-only receiver feeds lack the sample timing this requires. [SDR hardware, SigMF recordings and nodes](docs/NODES.md)

## Documentation

| I want to… | Start here |
| --- | --- |
| Configure the monitor, storage or public receivers | [Operations](docs/PRODUCTION.md) · [Receiver fair use](docs/LIVE-SOURCES.md) |
| Read results from another application | [HTTP API and events](docs/API.md) |
| Build, test or use the command line | [Development guide](docs/DEVELOPMENT.md) |
| Report a problem or contribute a change | [GitHub issues](https://github.com/s1lviu/meridian-tdoa/issues) · [Contributing](CONTRIBUTING.md) |

[![Verify Meridian on main](https://github.com/s1lviu/meridian-tdoa/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/s1lviu/meridian-tdoa/actions/workflows/ci.yml)

## License

Meridian is licensed under GPL-3.0-or-later. Bundled recordings, map data and libraries have their own terms. [License](LICENSE) · [Third-party notices](THIRD_PARTY.md)

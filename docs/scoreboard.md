# sakofa scoreboard

Generated 2026-12-07 by `scripts/scoreboard.sh` on one Linux machine (8 threads), dev profile, default features. Times in seconds, disk in MB. Every number is reproducible: rerun the script.

Scenarios: **cold** = empty target and caches · **warm** = empty `target/` but caches kept (new worktree, fresh clone, CI with cache) · **noop** = nothing changed · **edit** = one-line edit to the leaf file listed in `scripts/scoreboard-repos.txt` · **disk** = total for 2 checkouts plus caches.

## Summary

sakofa ran **natively on 19 of 20** repos; the rest were handed to cargo by the fail-safe (same speed as cargo, listed below with the reason).

Median speedup of sakofa (other tool time ÷ sakofa time; >1 means sakofa is faster, for disk: other size ÷ sakofa size):

| vs | cold | warm | noop | edit | disk |
|---|---|---|---|---|---|
| cargo | 0.97× (n=20) | 39.84× (n=20) | 3.96× (n=20) | 1.09× (n=20) | 1.27× (n=20) |
| sccache | 1.13× (n=20) | 12.84× (n=20) | 4.10× (n=20) | 1.11× (n=20) | 1.39× (n=20) |
| kache | 1.06× (n=20) | 1.77× (n=20) | 3.90× (n=20) | 3.54× (n=20) | 1.41× (n=20) |

Not installed, not measured: blaze, rune, mitts. CI caches such as Swatinem/rust-cache only exist inside GitHub Actions and are not comparable locally.


## Per repository


### cold

| repo | cargo | sakofa | sccache | kache | sakofa mode |
|---|---|---|---|---|---|
| [BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep) @3e85c6c | **9.750** | 10.259 | 11.983 | 9.791 | native |
| [sharkdp/bat](https://github.com/sharkdp/bat) @384e666 | **36.347** | 39.644 | 45.652 | 41.726 | native |
| [sharkdp/fd](https://github.com/sharkdp/fd) @e6d2099 | 59.769 | **59.738** | 73.362 | 68.934 | native |
| [sharkdp/hyperfine](https://github.com/sharkdp/hyperfine) @c516152 | **14.958** | 15.428 | 18.607 | 16.991 | native |
| [XAMPPRocky/tokei](https://github.com/XAMPPRocky/tokei) @c14f744 | **21.724** | 23.002 | 25.682 | 24.929 | native |
| [ajeetdsouza/zoxide](https://github.com/ajeetdsouza/zoxide) @155acd3 | **10.650** | 11.093 | 12.059 | 11.703 | native |
| [casey/just](https://github.com/casey/just) @62784c2 | **21.520** | 22.408 | 24.470 | 23.106 | native |
| [dandavison/delta](https://github.com/dandavison/delta) @2d54add | **64.057** | 66.131 | 79.562 | 69.459 | native |
| [bootandy/dust](https://github.com/bootandy/dust) @09f8f43 | 13.397 | **12.712** | 14.228 | 14.211 | native |
| [eza-community/eza](https://github.com/eza-community/eza) @471bfbc | **30.258** | 30.577 | 36.342 | 32.123 | native |
| [chmln/sd](https://github.com/chmln/sd) @44febdf | 7.993 | **7.652** | 8.234 | 8.259 | native |
| [tealdeer-rs/tealdeer](https://github.com/tealdeer-rs/tealdeer) @05ffe10 | **15.825** | 16.079 | 18.517 | 18.370 | native |
| [rust-lang/mdBook](https://github.com/rust-lang/mdBook) @9392ef3 | **33.638** | 37.457 | 41.703 | 39.651 | native |
| [ClementTsang/bottom](https://github.com/ClementTsang/bottom) @e77a635 | **98.646** | 101.873 | 106.944 | 110.306 | native |
| [starship/starship](https://github.com/starship/starship) @950b14d | **64.999** | 68.496 | 77.031 | 71.911 | native |
| [typst/typst](https://github.com/typst/typst) @695ff9b | **367.539** | 381.170 | 389.885 | 379.922 | native |
| [nextest-rs/nextest](https://github.com/nextest-rs/nextest) @5f5c1cc | 101.673 | **101.641** | 117.387 | 109.063 | fallback: config key build.rustflags in nextest/.cargo/config.toml |
| [Wilfred/difftastic](https://github.com/Wilfred/difftastic) @73772ca | **88.256** | 92.037 | 111.777 | 91.924 | native |
| [rust-lang/rustlings](https://github.com/rust-lang/rustlings) @ba42550 | **9.578** | 10.236 | 11.494 | 11.701 | native |
| [nushell/nushell](https://github.com/nushell/nushell) @7894396 | 209.871 | 210.402 | 238.630 | **202.367** | native |

### warm

| repo | cargo | sakofa | sccache | kache | sakofa mode |
|---|---|---|---|---|---|
| [BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep) @3e85c6c | 9.635 | **0.296** | 4.849 | 0.555 | native |
| [sharkdp/bat](https://github.com/sharkdp/bat) @384e666 | 36.113 | **0.723** | 7.924 | 2.020 | native |
| [sharkdp/fd](https://github.com/sharkdp/fd) @e6d2099 | 59.372 | **0.293** | 12.646 | 0.947 | native |
| [sharkdp/hyperfine](https://github.com/sharkdp/hyperfine) @c516152 | 14.985 | **0.343** | 4.224 | 0.627 | native |
| [XAMPPRocky/tokei](https://github.com/XAMPPRocky/tokei) @c14f744 | 21.323 | **0.607** | 6.281 | 0.775 | native |
| [ajeetdsouza/zoxide](https://github.com/ajeetdsouza/zoxide) @155acd3 | 10.504 | **0.300** | 3.964 | 0.447 | native |
| [casey/just](https://github.com/casey/just) @62784c2 | 21.075 | **0.430** | 10.634 | 0.808 | native |
| [dandavison/delta](https://github.com/dandavison/delta) @2d54add | 63.375 | **0.802** | 13.257 | 2.249 | native |
| [bootandy/dust](https://github.com/bootandy/dust) @09f8f43 | 12.247 | **0.348** | 4.244 | 0.502 | native |
| [eza-community/eza](https://github.com/eza-community/eza) @471bfbc | 30.299 | **0.535** | 12.408 | 0.941 | native |
| [chmln/sd](https://github.com/chmln/sd) @44febdf | 7.282 | **0.093** | 2.093 | 0.407 | native |
| [tealdeer-rs/tealdeer](https://github.com/tealdeer-rs/tealdeer) @05ffe10 | 15.788 | **0.357** | 4.469 | 0.635 | native |
| [rust-lang/mdBook](https://github.com/rust-lang/mdBook) @9392ef3 | 33.327 | **0.926** | 10.396 | 1.569 | native |
| [ClementTsang/bottom](https://github.com/ClementTsang/bottom) @e77a635 | 98.009 | **0.615** | 35.463 | 1.008 | native |
| [starship/starship](https://github.com/starship/starship) @950b14d | 65.263 | 18.755 | 24.348 | **2.717** | native |
| [typst/typst](https://github.com/typst/typst) @695ff9b | 367.903 | **1.923** | 111.237 | 4.818 | native |
| [nextest-rs/nextest](https://github.com/nextest-rs/nextest) @5f5c1cc | 101.526 | 101.094 | 35.559 | **10.615** | fallback: config key build.rustflags in nextest/.cargo/config.toml |
| [Wilfred/difftastic](https://github.com/Wilfred/difftastic) @73772ca | 90.831 | 3.704 | 20.027 | **1.717** | native |
| [rust-lang/rustlings](https://github.com/rust-lang/rustlings) @ba42550 | 9.793 | **0.312** | 4.107 | 0.701 | native |
| [nushell/nushell](https://github.com/nushell/nushell) @7894396 | 222.752 | **15.926** | 106.086 | 20.212 | native |

### noop

| repo | cargo | sakofa | sccache | kache | sakofa mode |
|---|---|---|---|---|---|
| [BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep) @3e85c6c | 0.050 | **0.014** | 0.051 | 0.051 | native |
| [sharkdp/bat](https://github.com/sharkdp/bat) @384e666 | 0.152 | **0.043** | 0.164 | 0.160 | native |
| [sharkdp/fd](https://github.com/sharkdp/fd) @e6d2099 | 0.061 | **0.015** | 0.063 | 0.063 | native |
| [sharkdp/hyperfine](https://github.com/sharkdp/hyperfine) @c516152 | 0.075 | **0.016** | 0.077 | 0.079 | native |
| [XAMPPRocky/tokei](https://github.com/XAMPPRocky/tokei) @c14f744 | 0.096 | **0.028** | 0.098 | 0.100 | native |
| [ajeetdsouza/zoxide](https://github.com/ajeetdsouza/zoxide) @155acd3 | 0.061 | **0.015** | 0.063 | 0.063 | native |
| [casey/just](https://github.com/casey/just) @62784c2 | 0.083 | **0.019** | 0.084 | 0.095 | native |
| [dandavison/delta](https://github.com/dandavison/delta) @2d54add | 0.167 | **0.031** | 0.174 | 0.174 | native |
| [bootandy/dust](https://github.com/bootandy/dust) @09f8f43 | 0.436 | **0.056** | 0.448 | 0.140 | native |
| [eza-community/eza](https://github.com/eza-community/eza) @471bfbc | 0.125 | **0.021** | 0.129 | 0.147 | native |
| [chmln/sd](https://github.com/chmln/sd) @44febdf | 0.054 | **0.014** | 0.056 | 0.057 | native |
| [tealdeer-rs/tealdeer](https://github.com/tealdeer-rs/tealdeer) @05ffe10 | 0.078 | **0.016** | 0.081 | 0.081 | native |
| [rust-lang/mdBook](https://github.com/rust-lang/mdBook) @9392ef3 | 0.138 | **0.028** | 0.144 | 0.144 | native |
| [ClementTsang/bottom](https://github.com/ClementTsang/bottom) @e77a635 | 0.148 | **0.040** | 0.109 | 0.111 | native |
| [starship/starship](https://github.com/starship/starship) @950b14d | 0.209 | **0.088** | 0.199 | 0.201 | native |
| [typst/typst](https://github.com/typst/typst) @695ff9b | 0.227 | **0.176** | 0.231 | 0.228 | native |
| [nextest-rs/nextest](https://github.com/nextest-rs/nextest) @5f5c1cc | **0.260** | 0.264 | 0.725 | 0.280 | fallback: config key build.rustflags in nextest/.cargo/config.toml |
| [Wilfred/difftastic](https://github.com/Wilfred/difftastic) @73772ca | 0.135 | **0.027** | 0.131 | 0.139 | native |
| [rust-lang/rustlings](https://github.com/rust-lang/rustlings) @ba42550 | 0.065 | **0.027** | 0.068 | 0.067 | native |
| [nushell/nushell](https://github.com/nushell/nushell) @7894396 | 0.609 | **0.161** | 0.485 | 0.493 | native |

### edit

| repo | cargo | sakofa | sccache | kache | sakofa mode |
|---|---|---|---|---|---|
| [BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep) @3e85c6c | 0.523 | **0.521** | 0.553 | 2.502 | native |
| [sharkdp/bat](https://github.com/sharkdp/bat) @384e666 | 0.770 | **0.719** | 0.852 | 1.424 | native |
| [sharkdp/fd](https://github.com/sharkdp/fd) @e6d2099 | 0.464 | **0.418** | 0.465 | 1.643 | native |
| [sharkdp/hyperfine](https://github.com/sharkdp/hyperfine) @c516152 | 0.453 | **0.388** | 0.455 | 1.989 | native |
| [XAMPPRocky/tokei](https://github.com/XAMPPRocky/tokei) @c14f744 | 0.880 | **0.529** | 0.959 | 1.791 | native |
| [ajeetdsouza/zoxide](https://github.com/ajeetdsouza/zoxide) @155acd3 | 0.434 | **0.392** | 0.436 | 1.752 | native |
| [casey/just](https://github.com/casey/just) @62784c2 | 1.397 | **0.432** | 1.408 | 0.915 | native |
| [dandavison/delta](https://github.com/dandavison/delta) @2d54add | **1.419** | 1.456 | 1.459 | 5.297 | native |
| [bootandy/dust](https://github.com/bootandy/dust) @09f8f43 | 0.442 | **0.415** | 0.456 | 1.866 | native |
| [eza-community/eza](https://github.com/eza-community/eza) @471bfbc | 1.876 | **0.990** | 1.902 | 4.740 | native |
| [chmln/sd](https://github.com/chmln/sd) @44febdf | 0.232 | **0.212** | 0.235 | 0.460 | native |
| [tealdeer-rs/tealdeer](https://github.com/tealdeer-rs/tealdeer) @05ffe10 | **0.533** | 0.553 | 0.541 | 2.172 | native |
| [rust-lang/mdBook](https://github.com/rust-lang/mdBook) @9392ef3 | 0.854 | **0.791** | 0.837 | 2.718 | native |
| [ClementTsang/bottom](https://github.com/ClementTsang/bottom) @e77a635 | **0.397** | 0.409 | 0.452 | 0.696 | native |
| [starship/starship](https://github.com/starship/starship) @950b14d | 1.109 | **1.012** | 1.097 | 1.459 | native |
| [typst/typst](https://github.com/typst/typst) @695ff9b | **4.309** | 5.584 | 5.479 | 7.796 | native |
| [nextest-rs/nextest](https://github.com/nextest-rs/nextest) @5f5c1cc | 1.487 | **1.246** | 2.219 | 5.762 | fallback: config key build.rustflags in nextest/.cargo/config.toml |
| [Wilfred/difftastic](https://github.com/Wilfred/difftastic) @73772ca | 2.875 | **2.738** | 2.752 | 5.202 | native |
| [rust-lang/rustlings](https://github.com/rust-lang/rustlings) @ba42550 | 0.438 | **0.385** | 0.428 | 1.768 | native |
| [nushell/nushell](https://github.com/nushell/nushell) @7894396 | 24.667 | 25.079 | **22.076** | 48.848 | native |

### disk

| repo | cargo | sakofa | sccache | kache | sakofa mode |
|---|---|---|---|---|---|
| [BurntSushi/ripgrep](https://github.com/BurntSushi/ripgrep) @3e85c6c | 792 | 845 | 831 | **671** | native |
| [sharkdp/bat](https://github.com/sharkdp/bat) @384e666 | 2296 | **1777** | 2525 | 2506 | native |
| [sharkdp/fd](https://github.com/sharkdp/fd) @e6d2099 | 741 | **488** | 950 | 961 | native |
| [sharkdp/hyperfine](https://github.com/sharkdp/hyperfine) @c516152 | 727 | **529** | 793 | 816 | native |
| [XAMPPRocky/tokei](https://github.com/XAMPPRocky/tokei) @c14f744 | 1398 | **1069** | 1521 | 1501 | native |
| [ajeetdsouza/zoxide](https://github.com/ajeetdsouza/zoxide) @155acd3 | 555 | **404** | 597 | 622 | native |
| [casey/just](https://github.com/casey/just) @62784c2 | 1535 | 1444 | 1615 | **1388** | native |
| [dandavison/delta](https://github.com/dandavison/delta) @2d54add | 3161 | **2354** | 3540 | 4000 | native |
| [bootandy/dust](https://github.com/bootandy/dust) @09f8f43 | 770 | **592** | 832 | 859 | native |
| [eza-community/eza](https://github.com/eza-community/eza) @471bfbc | 1194 | **943** | 1324 | 1277 | native |
| [chmln/sd](https://github.com/chmln/sd) @44febdf | 537 | **444** | 570 | 678 | native |
| [tealdeer-rs/tealdeer](https://github.com/tealdeer-rs/tealdeer) @05ffe10 | 803 | **635** | 870 | 905 | native |
| [rust-lang/mdBook](https://github.com/rust-lang/mdBook) @9392ef3 | 2454 | **1948** | 2681 | 2515 | native |
| [ClementTsang/bottom](https://github.com/ClementTsang/bottom) @e77a635 | 2248 | **1891** | 2401 | 2200 | native |
| [starship/starship](https://github.com/starship/starship) @950b14d | **4742** | 7432 | 5111 | 5319 | native |
| [typst/typst](https://github.com/typst/typst) @695ff9b | 13549 | 14263 | 14515 | **9170** | native |
| [nextest-rs/nextest](https://github.com/nextest-rs/nextest) @5f5c1cc | 7479 | 7479 | 7853 | **7293** | fallback: config key build.rustflags in nextest/.cargo/config.toml |
| [Wilfred/difftastic](https://github.com/Wilfred/difftastic) @73772ca | 2783 | **2025** | 3061 | 3885 | native |
| [rust-lang/rustlings](https://github.com/rust-lang/rustlings) @ba42550 | 586 | **444** | 642 | 678 | native |
| [nushell/nushell](https://github.com/nushell/nushell) @7894396 | 15492 | 26520 | 16399 | **12327** | native |

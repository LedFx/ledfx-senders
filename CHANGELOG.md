# Changelog

## [0.13.0](https://github.com/LedFx/led-protocols/compare/v0.12.0...v0.13.0) (2027-01-02)


### ⚠ BREAKING CHANGES

* one pattern for every sender ([#132](https://github.com/LedFx/led-protocols/issues/132))
* clamp levels to 0 to 255 in every protocol ([#126](https://github.com/LedFx/led-protocols/issues/126))
* remove PacketBanks, ChannelLayout.spans and ArtNetSender.validate_layout ([#116](https://github.com/LedFx/led-protocols/issues/116))
* **realtime:** refuse more than 500 LEDs for RGB (HyperHDR) ([#106](https://github.com/LedFx/led-protocols/issues/106))
* **e131:** send sync packets only when asked to ([#107](https://github.com/LedFx/led-protocols/issues/107))

### Features

* clamp levels to 0 to 255 in every protocol ([#126](https://github.com/LedFx/led-protocols/issues/126)) ([892dc72](https://github.com/LedFx/led-protocols/commit/892dc72d353991a04c2a81b1dae949fc9fec5830))
* DMX USB Pro, for DMX lights on a serial port ([#118](https://github.com/LedFx/led-protocols/issues/118)) ([abd3833](https://github.com/LedFx/led-protocols/commit/abd38331be1174010ad510f2ed38555f9a126671))
* **e131:** send sync packets only when asked to ([#107](https://github.com/LedFx/led-protocols/issues/107)) ([739043d](https://github.com/LedFx/led-protocols/commit/739043d5a1027417fec5b10f81553d6154168db2))
* encode frames for HyperSerial boards (AWA) ([#117](https://github.com/LedFx/led-protocols/issues/117)) ([db341dc](https://github.com/LedFx/led-protocols/commit/db341dcbc6e0373170f54b52f753fbac003cd32c))
* license the library under MIT or Apache-2.0 ([#128](https://github.com/LedFx/led-protocols/issues/128)) ([79599b4](https://github.com/LedFx/led-protocols/commit/79599b4987c2964489e959e73c76484392cfe1a8))
* one pattern for every sender ([#132](https://github.com/LedFx/led-protocols/issues/132)) ([276cfed](https://github.com/LedFx/led-protocols/commit/276cfed90f90d554788451be585ceba3531f9ab1))
* wheels for Alpine ([#133](https://github.com/LedFx/led-protocols/issues/133)) ([4403334](https://github.com/LedFx/led-protocols/commit/4403334ea78966527318d8a00cffb8bcdff55dea))
* **wiz:** send colors to WiZ lamps ([#120](https://github.com/LedFx/led-protocols/issues/120)) ([8ec98fe](https://github.com/LedFx/led-protocols/commit/8ec98fe4aa20bd6a6470c0adb9e78ce6e66aae78))
* **yeelight:** stream one color to Yeelight lamps ([#119](https://github.com/LedFx/led-protocols/issues/119)) ([6b735a3](https://github.com/LedFx/led-protocols/commit/6b735a39f48a266a12474d990f8e56ab20c0153c))


### Bug Fixes

* **deps:** update rust crate pyo3 to v0.30.1 ([#113](https://github.com/LedFx/led-protocols/issues/113)) ([13ac8c6](https://github.com/LedFx/led-protocols/commit/13ac8c6ac37e477703b6d72ac0482a5c0fc9163a))
* don't let a light that is off make send wait ([#125](https://github.com/LedFx/led-protocols/issues/125)) ([c7142bf](https://github.com/LedFx/led-protocols/commit/c7142bf783905e2831f1482c19c026a6a5cee7bd))
* keep the pointers of a batch valid by Rust's aliasing rules ([#130](https://github.com/LedFx/led-protocols/issues/130)) ([1a81c85](https://github.com/LedFx/led-protocols/commit/1a81c8513b91ebda968240a8a41f97e6d9247757))
* leave a stray .gitignore out of the wheels ([#134](https://github.com/LedFx/led-protocols/issues/134)) ([96293ad](https://github.com/LedFx/led-protocols/commit/96293ad97167bc1637069036db948cd21db75643))
* look at a frame again after a wait for the lock ([#131](https://github.com/LedFx/led-protocols/issues/131)) ([d828e32](https://github.com/LedFx/led-protocols/commit/d828e328bc54112c1ce5a755a7a23f549a52d00f))
* put the licenses of the Rust crates into the wheels ([#123](https://github.com/LedFx/led-protocols/issues/123)) ([50ddb3d](https://github.com/LedFx/led-protocols/commit/50ddb3de5726cc580c96c414cc07c8c1491c60dc))
* **realtime:** correct LEDs that missed a packet also while the picture changes ([#105](https://github.com/LedFx/led-protocols/issues/105)) ([24671c2](https://github.com/LedFx/led-protocols/commit/24671c2a9ee5c4ef88baa1acf89b0db80f64ef04))
* **realtime:** refresh every LED of an unchanged picture ([#101](https://github.com/LedFx/led-protocols/issues/101)) ([b587f6b](https://github.com/LedFx/led-protocols/commit/b587f6bda4f979565b0d56f73581b8e8b262817c))
* **realtime:** refuse more than 500 LEDs for RGB (HyperHDR) ([#106](https://github.com/LedFx/led-protocols/issues/106)) ([b1239b8](https://github.com/LedFx/led-protocols/commit/b1239b8e9e1770f46d1a35593eb9657022108e49))
* **realtime:** send a still picture to HyperHDR before it lets go ([#115](https://github.com/LedFx/led-protocols/issues/115)) ([439f784](https://github.com/LedFx/led-protocols/commit/439f784d16e0d3e351b2aabe2bfa7f7abcc36196))


### Performance Improvements

* examine the buffer of a frame once ([#129](https://github.com/LedFx/led-protocols/issues/129)) ([937d8a6](https://github.com/LedFx/led-protocols/commit/937d8a6cc86da27a3e0029bc4da6bc928b645b82))
* let Linux and Windows cut a frame into its packets ([#121](https://github.com/LedFx/led-protocols/issues/121)) ([d084393](https://github.com/LedFx/led-protocols/commit/d08439387064c03de24fa09b111605c0afd2f091))
* read the clock only when a send has to wait ([#127](https://github.com/LedFx/led-protocols/issues/127)) ([a385794](https://github.com/LedFx/led-protocols/commit/a3857947f1f50c719a36e3ab12dcce101352e0fa))
* send small frames with the GIL ([#124](https://github.com/LedFx/led-protocols/issues/124)) ([58cbb9b](https://github.com/LedFx/led-protocols/commit/58cbb9bf1db44a513f15d28713deee1c8263a8ab))
* take the common frames without a way through Python ([#122](https://github.com/LedFx/led-protocols/issues/122)) ([45aca44](https://github.com/LedFx/led-protocols/commit/45aca4418ace3891a2c9b8d079e997af5c6f81cb))


### Documentation

* a README for people who send frames to lights ([#102](https://github.com/LedFx/led-protocols/issues/102)) ([f88b8db](https://github.com/LedFx/led-protocols/commit/f88b8dbb77c25857a75f37184ca1e88a3c7c5952))
* build a website from the documentation ([#137](https://github.com/LedFx/led-protocols/issues/137)) ([52bf777](https://github.com/LedFx/led-protocols/commit/52bf777625c7e6c49ba07e48752b11edee04522c))


### Code Refactoring

* remove PacketBanks, ChannelLayout.spans and ArtNetSender.validate_layout ([#116](https://github.com/LedFx/led-protocols/issues/116)) ([da7a086](https://github.com/LedFx/led-protocols/commit/da7a0865bd144307ea6508144f7f3990e51ab2b4))

## [0.12.0](https://github.com/LedFx/led-protocols/compare/v0.11.0...v0.12.0) (2027-01-01)


### ⚠ BREAKING CHANGES

* rename the package to led-protocols ([#97](https://github.com/LedFx/led-protocols/issues/97))

### Features

* rename the package to led-protocols ([#97](https://github.com/LedFx/led-protocols/issues/97)) ([bb7e750](https://github.com/LedFx/led-protocols/commit/bb7e750e4ec02b2529b8dcb3d440ee46a48eef6b))

## [0.11.0](https://github.com/LedFx/ledfx-senders/compare/v0.10.0...v0.11.0) (2026-12-31)


### Features

* let lights with different universe sizes share a universe ([#96](https://github.com/LedFx/ledfx-senders/issues/96)) ([15a20f9](https://github.com/LedFx/ledfx-senders/commit/15a20f90472f010e83d2b8da2f46cc3e37d9addb))


### Bug Fixes

* raise every error of the system as an OSError ([#94](https://github.com/LedFx/ledfx-senders/issues/94)) ([8041b39](https://github.com/LedFx/ledfx-senders/commit/8041b39a369216d2c1b5afda62ca8346c7f44668))

## [0.10.0](https://github.com/LedFx/ledfx-senders/compare/v0.9.2...v0.10.0) (2026-12-30)


### Features

* **artnet:** ArtSync, and sequence numbers from 1 to 255 ([#91](https://github.com/LedFx/ledfx-senders/issues/91)) ([4fbcb0d](https://github.com/LedFx/ledfx-senders/commit/4fbcb0d66da80d71397d2a7650707c8827299ed8))
* color order and white LEDs for DDP and UDP realtime ([#90](https://github.com/LedFx/ledfx-senders/issues/90)) ([d9d61b2](https://github.com/LedFx/ledfx-senders/commit/d9d61b2d36c6f4b44184781933efc9248d5dd16d))
* several lights in the same Art-Net and sACN universes ([#92](https://github.com/LedFx/ledfx-senders/issues/92)) ([9866dd2](https://github.com/LedFx/ledfx-senders/commit/9866dd2f2a7f169b79cb6a17949e5f84e549a1dd))

## [0.9.2](https://github.com/LedFx/ledfx-senders/compare/v0.9.1...v0.9.2) (2026-12-28)


### Bug Fixes

* make the Linux wheels several times smaller ([#78](https://github.com/LedFx/ledfx-senders/issues/78)) ([efd956f](https://github.com/LedFx/ledfx-senders/commit/efd956fc6f67dc3b86ba7dfc282f9f9c656966b0))

## [0.9.1](https://github.com/LedFx/ledfx-senders/compare/v0.9.0...v0.9.1) (2026-12-26)


### Bug Fixes

* **realtime:** keep WLED packets within the 1460 bytes an ESP32 reads ([#71](https://github.com/LedFx/ledfx-senders/issues/71)) ([96f2a5c](https://github.com/LedFx/ledfx-senders/commit/96f2a5c3ea58aafa6091bc4a8e1d57275740d104))
* **transport:** report a closed receiver under QEMU too ([#67](https://github.com/LedFx/ledfx-senders/issues/67)) ([0e90a74](https://github.com/LedFx/ledfx-senders/commit/0e90a7447a5fa14d8bc66379877ec121f39adf8d))

## [0.9.0](https://github.com/LedFx/ledfx-senders/compare/v0.8.0...v0.9.0) (2026-12-24)


### Features

* **osc:** repeat an unchanged frame after a chosen time ([#64](https://github.com/LedFx/ledfx-senders/issues/64)) ([bb9ebdd](https://github.com/LedFx/ledfx-senders/commit/bb9ebddddcd45b947a07e9f12b5abc1a2107c3d6))

## [0.8.0](https://github.com/LedFx/ledfx-senders/compare/v0.7.0...v0.8.0) (2026-12-22)


### Features

* **lifx:** send frames to LIFX strips and tiles ([#61](https://github.com/LedFx/ledfx-senders/issues/61)) ([f0c0eeb](https://github.com/LedFx/ledfx-senders/commit/f0c0eeb861bcf163d1be5c6432b0e0e413d1e70e))
* **twinkly:** send real-time frames to Twinkly lights ([#60](https://github.com/LedFx/ledfx-senders/issues/60)) ([0fb70ab](https://github.com/LedFx/ledfx-senders/commit/0fb70abfca6dd3d7d4c6f55a6635cf764734be31))

## [0.7.0](https://github.com/LedFx/ledfx-senders/compare/v0.6.1...v0.7.0) (2026-12-21)


### Features

* **e131:** send to a broadcast address ([#58](https://github.com/LedFx/ledfx-senders/issues/58)) ([f440d7f](https://github.com/LedFx/ledfx-senders/commit/f440d7f0c27e7afa0799fda61804168c352559eb))


### Bug Fixes

* **govee:** write the real length into a frame ([#57](https://github.com/LedFx/ledfx-senders/issues/57)) ([43c932c](https://github.com/LedFx/ledfx-senders/commit/43c932c4c84db4ee5b54f919e430ac47fc825d53))

## [0.6.1](https://github.com/LedFx/ledfx-senders/compare/v0.6.0...v0.6.1) (2026-12-20)


### Bug Fixes

* report an absent host on Linux ([#53](https://github.com/LedFx/ledfx-senders/issues/53)) ([687d295](https://github.com/LedFx/ledfx-senders/commit/687d29562a8341490ff8abda7958fb165042a6ae))

## [0.6.0](https://github.com/LedFx/ledfx-senders/compare/v0.5.1...v0.6.0) (2026-12-19)


### ⚠ BREAKING CHANGES

* typed IP destinations, and E131Sender.unicast() / multicast() ([#49](https://github.com/LedFx/ledfx-senders/issues/49))

### Features

* **encoders:** encode Nanoleaf TCP animData natively ([#47](https://github.com/LedFx/ledfx-senders/issues/47)) ([c09779a](https://github.com/LedFx/ledfx-senders/commit/c09779adacc3a4ea88ed7e1c974258a67194aa29))
* report an unreachable receiver from unicast senders ([#51](https://github.com/LedFx/ledfx-senders/issues/51)) ([e5a9243](https://github.com/LedFx/ledfx-senders/commit/e5a9243cd463ff5a0f287b8d44d24bbc4adb5c5e))
* typed IP destinations, and E131Sender.unicast() / multicast() ([#49](https://github.com/LedFx/ledfx-senders/issues/49)) ([55cf28e](https://github.com/LedFx/ledfx-senders/commit/55cf28e0a74dac64957ae262abec58bd0098314a))


### Bug Fixes

* **e131:** unicast sync to the receiver, discovery never fails a frame ([#52](https://github.com/LedFx/ledfx-senders/issues/52)) ([1166af2](https://github.com/LedFx/ledfx-senders/commit/1166af23a083356d0aa7c4efba3c109fec1dfaaa))

## [0.5.1](https://github.com/LedFx/ledfx-senders/compare/v0.5.0...v0.5.1) (2026-12-16)


### Bug Fixes

* **deps:** update rtc crates to 0.21.4 and handle PeerClosed ([#45](https://github.com/LedFx/ledfx-senders/issues/45)) ([e91b01e](https://github.com/LedFx/ledfx-senders/commit/e91b01e6cbd2c188fdc33397636bc003ba7271cc))
* **deps:** update rust crate bytes to v1.12.2 ([#36](https://github.com/LedFx/ledfx-senders/issues/36)) ([5b4549b](https://github.com/LedFx/ledfx-senders/commit/5b4549bbfb8b4d49f914cb5687636c4cd7782552))

## [0.5.0](https://github.com/LedFx/ledfx-senders/compare/v0.4.0...v0.5.0) (2026-12-16)


### Features

* **build:** publish manylinux armv7l wheels for 32-bit Raspberry Pi OS ([#17](https://github.com/LedFx/ledfx-senders/issues/17)) ([770aab0](https://github.com/LedFx/ledfx-senders/commit/770aab08303e156fa1a1ae388808ca77c2fb16bd))


### Bug Fixes

* **deps:** update rust crate bytes to v1.12.1 ([#31](https://github.com/LedFx/ledfx-senders/issues/31)) ([cc22af0](https://github.com/LedFx/ledfx-senders/commit/cc22af0386ea62eafa2b44cc7413f397672895af))
* **deps:** update rust crate rtc-crypto to v0.21.1 ([#32](https://github.com/LedFx/ledfx-senders/issues/32)) ([5f3c3fa](https://github.com/LedFx/ledfx-senders/commit/5f3c3fa9495319b66ed6a57784870b0f2195981e))
* **deps:** update rust crate rtc-shared to v0.21.1 ([#34](https://github.com/LedFx/ledfx-senders/issues/34)) ([65c0c20](https://github.com/LedFx/ledfx-senders/commit/65c0c20a18ca3a7454eba562d749d1b9fd0e2cb6))

## [0.4.0](https://github.com/LedFx/ledfx-senders/compare/v0.3.1...v0.4.0) (2026-10-10)


### Features

* **hue:** add bounded native DTLS sender ([#14](https://github.com/LedFx/ledfx-senders/issues/14)) ([0c04641](https://github.com/LedFx/ledfx-senders/commit/0c04641ff400c72b52651d62de99187e434f5e1f))


### Bug Fixes

* isolate PyPI upload sidecars from verified distributions ([#12](https://github.com/LedFx/ledfx-senders/issues/12)) ([aab94ed](https://github.com/LedFx/ledfx-senders/commit/aab94edd112aacb26807ee851e855445156ade23))

## [0.3.1](https://github.com/LedFx/ledfx-senders/compare/v0.3.0...v0.3.1) (2026-10-05)


### Bug Fixes

* publish through the draft-aware release action ([#10](https://github.com/LedFx/ledfx-senders/issues/10)) ([346a3dd](https://github.com/LedFx/ledfx-senders/commit/346a3dd896baa7090e0187c320a5562383759211))

## [0.3.0](https://github.com/LedFx/ledfx-senders/compare/v0.2.0...v0.3.0) (2026-10-05)


### Features

* expose consistent shared frame and protocol sender APIs ([#8](https://github.com/LedFx/ledfx-senders/issues/8)) ([ea958d3](https://github.com/LedFx/ledfx-senders/commit/ea958d3b4de5b3e378a5fc67ac3ff380c1af2a31))

## [0.2.0](https://github.com/LedFx/ledfx-senders/compare/v0.1.0...v0.2.0) (2026-10-04)


### Features

* add native packet senders, SIMD encoders and trusted publishing ([5ea96ec](https://github.com/LedFx/ledfx-senders/commit/5ea96ec8a3843e05cd51c1e84de132772db62112))
* add native vendor encoders and Nanoleaf UDP sender ([12d9030](https://github.com/LedFx/ledfx-senders/commit/12d9030a181a828b0738b04134e4dc5608f6d7a8))


### Bug Fixes

* define portable DDP floating conversion across input formats ([cd18001](https://github.com/LedFx/ledfx-senders/commit/cd180015e2492592be8e0451343b139bd55b0371))
* isolate wheel runtime and preserve strict type coverage ([b9b4be9](https://github.com/LedFx/ledfx-senders/commit/b9b4be9f3c9ab20a56118c8cf6af786e5123150b))
* preserve buffer formats and portable wheel contracts ([b5c248d](https://github.com/LedFx/ledfx-senders/commit/b5c248d7b2ea1107c4f975a979418a8abaae002e))
* repair portable wheel builds and contention validation ([0781cc8](https://github.com/LedFx/ledfx-senders/commit/0781cc85836fcb2c36a118c23c4b7f2a8c642dd0))
* validate receiver CID and refine policy SIMD dispatch ([ae8f023](https://github.com/LedFx/ledfx-senders/commit/ae8f023cf6da3edae667e328de188f20b4f861d2))


### Performance Improvements

* copy identity-order Adalight payload without permutation ([130f653](https://github.com/LedFx/ledfx-senders/commit/130f6531b87354a930d9b44c452003a828c20a08))
* evaluate bounded packing routes and structural DDP receiver ([8d375b9](https://github.com/LedFx/ledfx-senders/commit/8d375b92c351b395f10504ff24ba6c0acabec270))
* select measured ARM kernels by numeric policy and dtype ([b7ea708](https://github.com/LedFx/ledfx-senders/commit/b7ea7088218d377f92459de11d1929703611d812))

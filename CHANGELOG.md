# Changelog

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

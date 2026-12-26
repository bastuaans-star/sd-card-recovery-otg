ANDROID_NDK_VERSION ?= 28.2.13676358
ANDROID_SDK_ROOT ?= $(HOME)/Library/Android/sdk
export ANDROID_NDK_HOME ?= $(ANDROID_SDK_ROOT)/ndk/$(ANDROID_NDK_VERSION)
JNI_LIBS_DIR := android-app/app/src/main/jniLibs
KOTLIN_BINDINGS_DIR := android-app/app/src/main/kotlin

.PHONY: test-rust gen-img test-cli build-android-rust gen-bindings assemble-debug

test-rust:
	cargo test --workspace

gen-img:
	mkdir -p testdata/out
	cargo run -p recovery-cli -- gen-test-img --output testdata/sample_sd_quick_format.img --size-mb 16
	cargo run -p recovery-cli -- gen-test-img --output testdata/sample_sd_unsupported.img --size-mb 16 --inject-unsupported

test-cli: gen-img
	cargo run -p recovery-cli -- inspect testdata/sample_sd_quick_format.img
	cargo run -p recovery-cli -- scan testdata/sample_sd_quick_format.img --out-dir testdata/out/supported
	cargo run -p recovery-cli -- scan testdata/sample_sd_unsupported.img --out-dir testdata/out/unsupported || true

build-android-rust:
	cargo ndk -t arm64-v8a -t x86_64 -o $(JNI_LIBS_DIR) build --release -p recovery-ffi

gen-bindings:
	cargo build -p recovery-ffi
	cargo run -p recovery-ffi --bin uniffi-bindgen -- generate \
		--library target/debug/librecovery_ffi.dylib \
		--language kotlin \
		--out-dir $(KOTLIN_BINDINGS_DIR)

assemble-debug: build-android-rust gen-bindings
	cd android-app && ./gradlew assembleDebug

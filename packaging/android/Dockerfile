FROM rust:1-trixie
ENV ANDROID_HOME=/opt/android
RUN apt-get update && apt-get install -y --no-install-recommends \
    clang cmake jq just libasound2-dev nasm ninja-build openjdk-21-jdk-headless pkg-config unzip \
    && curl -fsSL -o /tmp/tools.zip https://dl.google.com/android/repository/commandlinetools-linux-13114758_latest.zip \
    && echo "7ec965280a073311c339e571cd5de778b9975026cfcbe79f2b1cdcb1e15317ee  /tmp/tools.zip" | sha256sum -c \
    && mkdir -p $ANDROID_HOME/cmdline-tools \
    && unzip -q /tmp/tools.zip -d $ANDROID_HOME/cmdline-tools \
    && mv $ANDROID_HOME/cmdline-tools/cmdline-tools $ANDROID_HOME/cmdline-tools/latest \
    && rm /tmp/tools.zip \
    && yes | $ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager --licenses >/dev/null \
    && $ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager --install \
        "platforms;android-37.0" "build-tools;36.0.0" "platform-tools" "ndk;29.0.14206865" >/dev/null \
    && chmod -R a+rwX $ANDROID_HOME /usr/local/rustup

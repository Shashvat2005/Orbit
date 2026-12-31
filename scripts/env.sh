# Source this from the checkout root when using the optional private rustup install.
if [ -x "$PWD/.local/cargo/bin/cargo" ]; then
    export CARGO_HOME="$PWD/.local/cargo"
    export RUSTUP_HOME="$PWD/.local/rustup"
    export PATH="$CARGO_HOME/bin:$PATH"
fi

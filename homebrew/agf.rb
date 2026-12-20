class Agf < Formula
  desc "Find, search, and resume local AI coding-agent sessions"
  homepage "https://github.com/subinium/agf"
  version "0.18.1"
  license "MIT"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-aarch64-apple-darwin.tar.gz"
      sha256 "13469dfa65b2c4dd3f5e38e1181147afc5471661bf11c6c3ef22a2b3892c912f"
    else
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-x86_64-apple-darwin.tar.gz"
      sha256 "075c866e78af4759e9c28942f722ff35ad4b0eecb5643175aa421cec83b3770f"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "7ecb52f7da97df41a7d0018082d116c6c82b81028684dff04c2680b285f816e9"
    else
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "5031b3e7c737b478d681dc03ca2cf02c3f7c0c54e6bfd57821f2cf9be7885e45"
    end
  end

  def install
    bin.install "agf"
  end

  test do
    assert_match "agf", shell_output("#{bin}/agf --help")
  end
end

class Agf < Formula
  desc "Find, search, and resume local AI coding-agent sessions"
  homepage "https://github.com/subinium/agf"
  version "0.19.2"
  license "MIT"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-aarch64-apple-darwin.tar.gz"
      sha256 "f7c878b1a8ceeb04ab144a78b52529b73a77488597948ff662ea75a914b3b7d3"
    else
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-x86_64-apple-darwin.tar.gz"
      sha256 "fb7fc376f7428824e67ff82b9848c3b1fe466b5cf9d821a3e2366e7aa2781417"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "1cae133c31e975539d7cbe2fcc90e157124177716d93b7ce9c282d917bbd94e4"
    else
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "166c9ed66764d3a6a8f559724e9081005946e5418e1b300949d2110d79cacc8d"
    end
  end

  def install
    bin.install "agf"
  end

  test do
    assert_match "agf", shell_output("#{bin}/agf --help")
  end
end

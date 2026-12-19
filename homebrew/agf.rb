class Agf < Formula
  desc "Find, search, and resume local AI coding-agent sessions"
  homepage "https://github.com/subinium/agf"
  version "0.18.0"
  license "MIT"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-aarch64-apple-darwin.tar.gz"
      sha256 "40525008d95a29649ec93c6ee837ec16cb76bd40620629105478a6206c1fb219"
    else
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-x86_64-apple-darwin.tar.gz"
      sha256 "068064606bfbf7c9baad234a9a6c0a4e3dfd9304d99e603beecb11493ab7ef24"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "7f51937d4c451d45f952d8a83229639769e12b131b22e11b0de6c70e6409605b"
    else
      url "https://github.com/subinium/agf/releases/download/v#{version}/agf-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "32ce6cba9597e3912c3ab69d15b69025171912c227d4cc6b1b75abb6db90e250"
    end
  end

  def install
    bin.install "agf"
  end

  test do
    assert_match "agf", shell_output("#{bin}/agf --help")
  end
end

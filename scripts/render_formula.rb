#!/usr/bin/env ruby
# frozen_string_literal: true

STABLE_VERSION = /(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)/

def stable_version(tag)
  match = /\Av(#{STABLE_VERSION})\z/.match(tag)
  abort "Expected a stable release tag such as v0.1.0." unless match
  match[1]
end

if ARGV.length == 3 && ARGV.first == "--compare-current"
  _, path, tag = ARGV
  candidate = stable_version(tag)
  declarations = File.readlines(path).select { |line| line.match?(/\A\s*version\b/) }
  current = /\A\s*version "(#{STABLE_VERSION})"\s*\z/.match(declarations.first.to_s)
  abort "Expected one explicit stable version in #{path}." unless declarations.one? && current

  comparison = current[1].split(".").map(&:to_i) <=> candidate.split(".").map(&:to_i)
  puts({ -1 => "older", 0 => "same", 1 => "newer" }.fetch(comparison))
  exit
end

abort "Usage: ruby scripts/render_formula.rb OWNER/REPO TAG SHA256" unless ARGV.length == 3

repository, tag, sha256 = ARGV
unless repository.match?(/\A[A-Za-z0-9-]+\/[A-Za-z0-9_.-]+\z/) && !%w[. ..].include?(repository.split("/").last)
  abort "Expected a GitHub repository in OWNER/REPO format."
end
version = stable_version(tag)
abort "Expected a lowercase SHA-256 digest." unless sha256.match?(/\A[0-9a-f]{64}\z/)

homepage = "https://github.com/#{repository}"
puts <<~FORMULA
  class Awsctl < Formula
    desc "Terminal interface for local AWS CLI profiles"
    homepage "#{homepage}"
    url "#{homepage}/releases/download/#{tag}/awsctl_darwin_arm64.tar.gz"
    version "#{version}"
    sha256 "#{sha256}"

    depends_on :macos
    depends_on arch: :arm64

    deny_network_access! :test

    def install
      bin.install "awsctl"
    end

    test do
      assert_equal "awsctl #{version}", shell_output("\#{bin}/awsctl --version").strip
    end
  end
FORMULA

# frozen_string_literal: true

# Offline structural regression for the repository's release trust boundary.
# This intentionally never executes a workflow run block, invokes gh, queries
# secrets, or claims to verify live GitHub environment settings.
require 'yaml'
require 'psych'
require 'minitest/autorun'

module ReleasePolicy
  class Refused < StandardError; end

  SIGNED_IF = "${{ needs.release.outputs.sparkle == 'true' && github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v') && github.repository == 'BelHetile/LiveWall' }}".freeze
  FORK_IF = "${{ needs.release.outputs.unsigned == 'true' && needs.release.outputs.sparkle != 'true' && github.repository != 'BelHetile/LiveWall' }}".freeze
  PRIVATE_REF = '${{ secrets.LIVEWALL_SPARKLE_PRIVATE_KEY }}'.freeze
  VALIDATE = 'Validate trusted tag, package and prior stable release'.freeze
  BUILD_ACTIVATION = 'Require production updater activation'.freeze
  SIGNER_ACTIVATION = 'Independently verify production updater activation'.freeze
  BUILD_ACTIVATION_IF = "${{ steps.version.outputs.sparkle == 'true' }}".freeze
  ACTIVATION_COMMAND = 'bash scripts/assert-production-updater.sh'.freeze
  DMG = 'Verify read-only DMG matches signed target'.freeze
  SIGN = 'Sign and verify exact archive and signed appcast'.freeze
  PUBLISH = 'Publish one immutable, complete signed release'.freeze
  FORK = 'Validate and publish legacy fork release'.freeze

  module_function

  def require_policy(condition, message)
    raise Refused, message unless condition
  end

  def reject_duplicate_keys(node)
    if node.is_a?(Psych::Nodes::Mapping)
      keys = node.children.each_slice(2).map do |k, _|
        require_policy(k.is_a?(Psych::Nodes::Scalar), 'complex mapping keys refused')
        k.value
      end
      require_policy(keys.uniq.length == keys.length, 'duplicate YAML mapping keys')
    end
    (node.children || []).each { |child| reject_duplicate_keys(child) }
  end

  def load_workflow(path)
    raw = File.read(path)
    reject_duplicate_keys(Psych.parse(raw))
    YAML.safe_load(raw, permitted_classes: [], permitted_symbols: [], aliases: false)
  end

  def references(value, path = [], result = [])
    case value
    when Hash
      value.each { |k, v| references(v, path + [k], result) }
    when Array
      value.each_with_index { |v, i| references(v, path + [i], result) }
    when String
      result << [path, value] if value.match?(/\$\{\{[^}]*\bsecrets\b/)
    end
    result
  end

  def steps(job)
    job.fetch('steps')
  end

  def named(job, name)
    found = steps(job).select { |step| step['name'] == name }
    require_policy(found.length == 1, "unique step missing: #{name}")
    found.fetch(0)
  end

  def strict_step(step)
    require_policy(!step.key?('if') && !step['continue-on-error'], 'trust step may not skip or ignore failure')
    require_policy(step.fetch('run').include?('set -euo pipefail'), 'trust step lacks fail-fast shell')
  end

  def ordered(text, fragments, label)
    offset = 0
    fragments.each do |fragment|
      at = text.index(fragment, offset)
      require_policy(!at.nil?, "#{label} missing/out-of-order: #{fragment}")
      offset = at + fragment.length
    end
  end

  def pinned_actions(job, require_no_checkout_credentials: false)
    steps(job).each do |step|
      next unless step['uses']
      require_policy(step['uses'].match?(%r{\A[\w.-]+/[\w.-]+@[0-9a-f]{40}\z}), 'action is not pinned to exact commit')
      if require_no_checkout_credentials && step['uses'].start_with?('actions/checkout@')
        require_policy(step.fetch('with').fetch('persist-credentials') == false, 'checkout persists credentials')
      end
    end
  end

  def require_fixture_step(job)
    fixture = named(job, 'Offline release policy and probe fixtures')
    require_policy(!fixture.key?('if') && !fixture['continue-on-error'], 'offline policy fixtures may skip or ignore failure')
    require_policy(fixture.fetch('run').lines.map(&:strip) == [
      'ruby scripts/test-release-policy.rb',
      'PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-qa-default-space-probe.py -v',
      'PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-sparkle-target-policy.py -v',
      'PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-sparkle-dmg-policy.py -v',
      'PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-qa-full-staging-feed-stress.py -v',
      'PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-qa-default-space-trial.py -v',
      'PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-release-package-layout.py -v'
    ], 'offline policy fixtures are missing or execute additional work')
  end

  def read_only_jobs(workflow)
    require_policy(workflow['permissions'] == {'contents' => 'read'}, 'workflow default not read-only')
    require_policy(references(workflow).empty?, 'build/regression workflow references a secret')
    require_fixture_step(workflow.fetch('jobs').fetch('portable'))
    workflow.fetch('jobs').each_value do |job|
      require_policy(!job.key?('permissions') || job['permissions'] == {'contents' => 'read'}, 'non-release job can write')
      require_policy(!job.key?('environment'), 'non-release job has deployment environment')
      pinned_actions(job)
      steps(job).each do |step|
        script = step['run'].to_s
        require_policy(!script.match?(/\bgh\s+release\s+(create|edit|upload|delete)\b/), 'non-release job publishes')
        require_policy(!script.match?(%r{scripts/(?:build\.sh\s+--install|qa-sparkle\.sh|qa-performance\.sh)}), 'non-release job runs active application QA/install')
      end
    end
  end

  def check_release(workflow)
    require_policy(workflow['permissions'] == {'contents' => 'read'}, 'release workflow default not read-only')
    triggers = workflow['on'] || workflow[true] # Psych 1.1 may parse on as boolean.
    require_policy(triggers.is_a?(Hash) && triggers.keys.sort == %w[push workflow_dispatch], 'unexpected release trigger')
    require_policy(triggers['push'] == {'tags' => ['v*']}, 'release push must be tags only')
    require_policy(workflow['concurrency']['cancel-in-progress'] == false, 'release cancellation may interrupt publication')
    jobs = workflow.fetch('jobs')
    require_policy(jobs.keys.sort == %w[publish-sparkle publish-unsigned release], 'unexpected release job')
    build, fork, signed = %w[release publish-unsigned publish-sparkle].map { |name| jobs.fetch(name) }
    require_policy(build['permissions'] == {'contents' => 'read'}, 'build job can write repository')
    require_policy(!build.key?('environment'), 'build job may access deployment environment')
    require_policy(!build.key?('if'), 'build job can skip required validation')
    [build, fork, signed].each { |job| pinned_actions(job, require_no_checkout_credentials: true) }

    build_script = steps(build).map { |s| s['run'].to_s }.join("\n")
    require_policy(!build_script.match?(/\bgh\s+release\s+(create|edit|upload|delete)\b/), 'read-only build publishes release')
    names = steps(build).map { |s| s['name'] }
    require_fixture_step(build)
    required_order = ['Version', 'Toolchain', BUILD_ACTIVATION, 'Format', 'Offline release policy and probe fixtures', 'Lint (including opt-in native test targets)',
                      'Unit and offline integration tests', 'Installer rollback fixtures',
                      'Compile native E2E tests (never run against the CI desktop)',
                      'Build LiveWall.app', 'Sparkle package and offline signed-update fixtures',
                      'Check the bundle', 'Package', 'Upload build']
    indices = required_order.map { |name| names.index(name) }
    require_policy(!indices.include?(nil) && indices == indices.sort && indices.uniq == indices, 'build gate/test order changed')
    required_order.each do |name|
      step = named(build, name)
      if name == BUILD_ACTIVATION
        require_policy(step['if'] == BUILD_ACTIVATION_IF && !step['continue-on-error'] && !step.key?('env'),
                       'official activation assertion may be skipped or receive credentials')
        require_policy(step.fetch('run').lines.map(&:strip) == ['set -euo pipefail', ACTIVATION_COMMAND],
                       'official activation assertion command changed')
      else
        require_policy(!step.key?('if') && !step['continue-on-error'], 'build validation may skip or ignore failure')
      end
    end
    version = named(build, 'Version').fetch('run')
    require_policy(version.include?('[[ -n "$SPARKLE_PUBLIC_KEY" ]]') &&
                   version.include?('"$GITHUB_REPOSITORY" != BelHetile/LiveWall && -z "$SPARKLE_PUBLIC_KEY"') &&
                   version.include?('"$GITHUB_EVENT_NAME" == push && "$GITHUB_REF" == refs/tags/v*'),
                   'canonical release/version fail-closed checks missing')
    output = named(build, 'Upload build').fetch('with')
    require_policy(output['if-no-files-found'] == 'error', 'missing build artifacts may be ignored')
    require_policy(output['path'].split.sort == %w[build/LiveWall-macOS.zip build/LiveWall.dmg build/SHA256SUMS.txt build/notes.md].sort,
                   'unexpected artifact upload contents')
    require_policy(output['name'] == 'LiveWall-${{ steps.version.outputs.value }}', 'artifact identity mismatch')

    require_policy(fork['needs'] == 'release' && fork['if'] == FORK_IF, 'unsigned fork publication gate widened')
    require_policy(signed['needs'] == 'release' && signed['if'] == SIGNED_IF, 'signed tag/canonical publication gate widened')
    [fork, signed].each do |job|
      require_policy(job['permissions'] == {'contents' => 'write'}, 'publisher permissions not narrowly scoped')
      downloader = steps(job).select { |step| step['uses'].to_s.start_with?('actions/download-artifact@') }
      require_policy(downloader.length == 1, 'publisher must download exact candidate once')
      require_policy(downloader.first['with'] == {'name' => 'LiveWall-${{ needs.release.outputs.version }}', 'path' => 'build/release-candidate'},
                     'publisher artifact identity/path mismatch')
      require_policy(!job.key?('env'), 'publisher job-level environment disallowed')
    end
    require_policy(!fork.key?('environment'), 'unsigned fork granted protected environment')
    require_policy(signed['environment'] == 'sparkle-release', 'signed publisher missing protected environment')

    fork_run = steps(fork).select { |s| s['run'] }
    require_policy(fork_run.map { |s| s['name'] } == [FORK], 'fork publisher runs unexpected code')
    strict_step(fork_run.first)
    ordered(fork_run.first['run'], ['"$GITHUB_REPOSITORY" != BelHetile/LiveWall && -z "$SPARKLE_PUBLIC_KEY"',
                                   'git rev-parse HEAD', 'refs/tags/$TAG', 'shasum -a 256 -c SHA256SUMS.txt',
                                   'gh release view "$TAG"', 'gh release create "$TAG"'], 'unsigned fork trust checks')

    signed_run = steps(signed).select { |s| s['run'] }
    require_policy(signed_run.map { |s| s['name'] } == [VALIDATE, SIGNER_ACTIVATION, DMG, SIGN, PUBLISH], 'signed trust/activation/manual-install/sign/publish order changed')
    signed_run.each { |step| strict_step(step) }
    validate, activation, dmg, sign, publish = signed_run
    require_policy(!activation.key?('env'), 'protected activation assertion must not receive token or secret environment')
    require_policy(activation.fetch('run').lines.map(&:strip) == [
      'set -euo pipefail',
      '[[ "$GITHUB_EVENT_NAME" == push && "$GITHUB_REPOSITORY" == BelHetile/LiveWall && "$GITHUB_REF" == refs/tags/v* && "$(git rev-parse HEAD)" == "$GITHUB_SHA" && "$(git rev-parse "$GITHUB_REF^{commit}")" == "$GITHUB_SHA" ]] || { echo "Activation assertion checkout mismatch." >&2; exit 1; }',
      'git ls-files --error-unmatch crates/app/src/updater.rs crates/app/src/updater/activation.rs scripts/assert-production-updater.rs scripts/assert-production-updater.sh >/dev/null',
      'git diff --quiet HEAD -- crates/app/src/updater.rs crates/app/src/updater/activation.rs scripts/assert-production-updater.rs scripts/assert-production-updater.sh || { echo "Activation assertion sources changed." >&2; exit 1; }',
      ACTIVATION_COMMAND
    ], 'protected activation assertion does not verify exact tracked checkout and compile same gate')
    ordered(validate['run'], ['git rev-parse HEAD', 'git merge-base --is-ancestor', 'shasum -a 256 -c SHA256SUMS.txt',
                              'scripts/sparkle-appcast.py --preflight-archive', 'ditto -x -k', 'codesign --verify --deep --strict',
                              'plutil -extract CFBundleVersion', 'PRIOR_TAG='], 'signed validation')
    require_policy(!dmg.key?('env'), 'manual-install DMG mount step must not receive token or secret environment')
    ordered(dmg['run'], ['DIST="$(scripts/sparkle.sh prepare)"', 'scripts/sparkle.sh cleanup "$DIST"',
                         'scripts/sparkle_target_digest.py --app "$CANDIDATE/extracted/LiveWall.app"',
                         '--archive "$CANDIDATE/LiveWall-macOS.zip"', '--bundle-id io.github.belhetile.livewall',
                         '--build "$(git rev-list --count HEAD)"', '--official-framework "$DIST/Sparkle.framework"',
                         '--source-root "$GITHUB_WORKSPACE"', '--manual-install-dmg "$CANDIDATE/LiveWall.dmg"',
                         '> "$CANDIDATE/manual-install-proof.json"'], 'exact manual installer proof before signing')
    ordered(sign['run'], ['set +x', 'seed="${LIVEWALL_SPARKLE_PRIVATE_KEY:-}"', 'unset LIVEWALL_SPARKLE_PRIVATE_KEY',
                          '[[ -n "$seed" ]]', 'scripts/sparkle.sh prepare', 'printf \'%s\' "$seed" | python3 scripts/sparkle-appcast.py',
                          'unset seed', 'shasum -a 256 appcast.xml > signed-appcast.sha256'], 'private signing scope')
    ordered(publish['run'], ['gh release view --json tagName', 'git ls-remote --tags',
                             'scripts/sparkle_target_digest.py --verify-release-candidate "$CANDIDATE"', 'gh release create "$TAG"',
                             '--verify-tag --draft', 'gh release download "$TAG"', 'cmp -s "$FILE"',
                             'scripts/sparkle_target_digest.py" --verify-release-candidate .',
                             'gh release view --json tagName', 'gh release edit "$TAG" --draft=false --latest'],
            'draft verification before publication')
    refs = references(workflow)
    sign_index = steps(signed).index(sign)
    require_policy(refs == [[['jobs', 'publish-sparkle', 'steps', sign_index, 'env', 'LIVEWALL_SPARKLE_PRIVATE_KEY'], PRIVATE_REF]],
                   'production secret scope widened or missing')
    true
  end
end

class ReleasePolicyTest < Minitest::Test
  ROOT = File.expand_path('..', __dir__)

  def release
    ReleasePolicy.load_workflow(File.join(ROOT, '.github/workflows/release.yml'))
  end

  def assert_refused
    data = release
    yield data
    assert_raises(ReleasePolicy::Refused) { ReleasePolicy.check_release(data) }
  end

  def test_repository_workflow_trust_boundary
    assert ReleasePolicy.check_release(release)
    %w[build regression].each do |name|
      ReleasePolicy.read_only_jobs(ReleasePolicy.load_workflow(File.join(ROOT, ".github/workflows/#{name}.yml")))
    end
  end

  def test_privilege_and_secret_scope_cannot_widen
    assert_refused { |d| d['jobs']['release']['permissions']['contents'] = 'write' }
    assert_refused { |d| d['jobs']['release']['env'] = {'LEAK' => ReleasePolicy::PRIVATE_REF} }
    assert_refused { |d| d['jobs']['publish-sparkle']['environment'] = 'unprotected' }
    assert_refused { |d| d['jobs']['publish-sparkle']['steps'][0]['with']['persist-credentials'] = true }
    assert_refused { |d| d['jobs']['publish-sparkle']['steps'][0]['uses'] = 'actions/checkout@main' }
    assert_refused { |d| d['jobs']['publish-sparkle']['steps'].last['env']['LEAK'] = ReleasePolicy::PRIVATE_REF }
  end

  def test_widened_release_event_or_repository_is_refused
    assert_refused { |d| d['jobs']['publish-sparkle']['if'] = '${{ true }}' }
    assert_refused { |d| d['jobs']['publish-unsigned']['if'] = d['jobs']['publish-unsigned']['if'].sub(" != 'BelHetile/LiveWall'", " == 'BelHetile/LiveWall'") }
    assert_refused { |d| (d['on'] || d[true])['pull_request'] = {} }
    assert_refused { |d| (d['on'] || d[true])['push'] = {'branches' => ['main']} }
  end

  def test_validation_never_skipped_and_draft_never_published_early
    assert_refused { |d| ReleasePolicy.named(d['jobs']['release'], 'Unit and offline integration tests')['continue-on-error'] = true }
    assert_refused { |d| ReleasePolicy.named(d['jobs']['publish-sparkle'], ReleasePolicy::VALIDATE)['if'] = '${{ false }}' }
    assert_refused { |d| d['jobs']['publish-sparkle']['steps'][-2], d['jobs']['publish-sparkle']['steps'][-1] = d['jobs']['publish-sparkle']['steps'][-1], d['jobs']['publish-sparkle']['steps'][-2] }
    assert_refused do |d|
      s = ReleasePolicy.named(d['jobs']['publish-sparkle'], ReleasePolicy::PUBLISH)
      s['run'] = s['run'].sub('--verify-tag --draft', '--verify-tag')
    end
    assert_refused do |d|
      s = ReleasePolicy.named(d['jobs']['publish-sparkle'], ReleasePolicy::PUBLISH)
      s['run'] = s['run'].sub('cmp -s "$FILE"', 'true "$FILE"')
    end
    assert_refused { |d| ReleasePolicy.named(d['jobs']['release'], 'Upload build')['with']['if-no-files-found'] = 'warn' }
  end

  def test_manual_install_proof_cannot_be_removed_skipped_or_moved_after_signing
    assert_refused { |d| d['jobs']['publish-sparkle']['steps'].reject! { |step| step['name'] == ReleasePolicy::DMG } }
    assert_refused { |d| ReleasePolicy.named(d['jobs']['publish-sparkle'], ReleasePolicy::DMG)['continue-on-error'] = true }
    assert_refused { |d| ReleasePolicy.named(d['jobs']['publish-sparkle'], ReleasePolicy::DMG)['env'] = {'GH_TOKEN' => 'fixture-token'} }
    assert_refused do |d|
      steps = d['jobs']['publish-sparkle']['steps']
      dmg = steps.find_index { |step| step['name'] == ReleasePolicy::DMG }
      signing = steps.find_index { |step| step['name'] == ReleasePolicy::SIGN }
      steps[dmg], steps[signing] = steps[signing], steps[dmg]
    end
    assert_refused do |d|
      step = ReleasePolicy.named(d['jobs']['publish-sparkle'], ReleasePolicy::DMG)
      step['run'] = step['run'].sub('--manual-install-dmg', '--unknown-unverified-dmg')
    end
    ['DIST="$(scripts/sparkle.sh prepare)"', 'scripts/sparkle.sh cleanup "$DIST"',
     '--official-framework "$DIST/Sparkle.framework"', '--source-root "$GITHUB_WORKSPACE"'].each do |required|
      assert_refused do |d|
        step = ReleasePolicy.named(d['jobs']['publish-sparkle'], ReleasePolicy::DMG)
        step['run'] = step['run'].sub(required, 'omitted-layout-proof')
      end
    end
    assert_refused do |d|
      step = ReleasePolicy.named(d['jobs']['publish-sparkle'], ReleasePolicy::SIGN)
      step['run'] = step['run'].sub('shasum -a 256 appcast.xml > signed-appcast.sha256', 'true')
    end
    assert_refused do |d|
      step = ReleasePolicy.named(d['jobs']['publish-sparkle'], ReleasePolicy::PUBLISH)
      proof = 'python3 scripts/sparkle_target_digest.py --verify-release-candidate "$CANDIDATE"'
      step['run'] = step['run'].sub(proof, 'true') + "\n#{proof}\n"
    end
  end

  def test_production_activation_gate_cannot_be_bypassed_or_leak_into_fork
    build = 'release'
    signed = 'publish-sparkle'
    assert_refused { |d| d['jobs'][build]['steps'].reject! { |s| s['name'] == ReleasePolicy::BUILD_ACTIVATION } }
    assert_refused { |d| ReleasePolicy.named(d['jobs'][build], ReleasePolicy::BUILD_ACTIVATION)['if'] = '${{ false }}' }
    assert_refused { |d| ReleasePolicy.named(d['jobs'][build], ReleasePolicy::BUILD_ACTIVATION)['continue-on-error'] = true }
    assert_refused { |d| ReleasePolicy.named(d['jobs'][build], ReleasePolicy::BUILD_ACTIVATION)['run'] = 'true' }
    assert_refused { |d| ReleasePolicy.named(d['jobs'][build], ReleasePolicy::BUILD_ACTIVATION)['env'] = {'GH_TOKEN' => 'fixture'} }
    assert_refused do |d|
      steps = d['jobs'][build]['steps']
      first = steps.index(ReleasePolicy.named(d['jobs'][build], ReleasePolicy::BUILD_ACTIVATION))
      second = steps.index(ReleasePolicy.named(d['jobs'][build], 'Build LiveWall.app'))
      steps[first], steps[second] = steps[second], steps[first]
    end
    assert_refused { |d| d['jobs'][signed]['steps'].reject! { |s| s['name'] == ReleasePolicy::SIGNER_ACTIVATION } }
    assert_refused { |d| ReleasePolicy.named(d['jobs'][signed], ReleasePolicy::SIGNER_ACTIVATION)['if'] = '${{ false }}' }
    assert_refused { |d| ReleasePolicy.named(d['jobs'][signed], ReleasePolicy::SIGNER_ACTIVATION)['env'] = {'GH_TOKEN' => 'fixture'} }
    assert_refused do |d|
      step = ReleasePolicy.named(d['jobs'][signed], ReleasePolicy::SIGNER_ACTIVATION)
      step['run'] = step['run'].sub('git diff --quiet HEAD', 'true')
    end
    assert_refused do |d|
      steps = d['jobs'][signed]['steps']
      first = steps.index(ReleasePolicy.named(d['jobs'][signed], ReleasePolicy::SIGNER_ACTIVATION))
      second = steps.index(ReleasePolicy.named(d['jobs'][signed], ReleasePolicy::SIGN))
      steps[first], steps[second] = steps[second], steps[first]
    end
    assert_refused do |d|
      d['jobs']['publish-unsigned']['steps'] << {'name' => ReleasePolicy::BUILD_ACTIVATION, 'run' => ReleasePolicy::ACTIVATION_COMMAND}
    end
  end

  def test_release_assertion_compiles_the_runtime_function_instead_of_a_second_setting
    runtime = File.read(File.join(ROOT, 'crates/app/src/updater.rs'))
    helper = File.read(File.join(ROOT, 'scripts/assert-production-updater.rs'))
    shell = File.read(File.join(ROOT, 'scripts/assert-production-updater.sh'))
    assert_includes runtime, 'mod activation;'
    assert_includes runtime, 'pub(crate) use activation::production_install_enabled;'
    refute_includes runtime, 'const PRODUCTION_INSTALL_VERIFIED'
    refute_includes runtime, 'fn production_install_enabled('
    assert_includes helper, '#[path = "../crates/app/src/updater/activation.rs"]'
    assert_includes helper, 'activation::production_install_enabled(),'
    assert_includes helper, 'const _: () = assert!('
    assert_includes shell, '--emit=metadata -D warnings'
    assert_includes shell, 'scripts/assert-production-updater.rs -o "$scratch/activation.rmeta"'
    refute_match(/\bcargo\s+(?:run|build|test)\b/, shell)
  end

  def test_duplicate_mapping_keys_refused
    assert_raises(ReleasePolicy::Refused) do
      ReleasePolicy.reject_duplicate_keys(Psych.parse("jobs:\n  release:\n    permissions: {}\n    permissions: {contents: write}\n"))
    end
  end
end

# Execute only the two reviewed, exact run blocks using a minimal synthetic
# environment. Their digests deliberately require review after any workflow
# edit. No inherited token, actual gh/git, or network-capable command on PATH.
require 'open3'
require 'tmpdir'
require 'fileutils'
require 'digest'

class ReleaseShellFixtures < Minitest::Test
  ROOT = File.expand_path('..', __dir__)
  VERSION_DIGEST = 'cffe72b7970198c373e61d2761c9694867a62ae4279a987ee6427dda4233de2d'
  FORK_DIGEST = '0211bb0dfaa6f26a182b6bd519a412f10d706d6021eea945f5fae6480cfe1e87'
  CANONICAL = 'BelHetile/LiveWall'
  FORK_REPO = 'fixture/LiveWall'
  SHA = 'a' * 40
  OTHER = 'b' * 40

  def reviewed_script(job, step_name, expected)
    workflow = ReleasePolicy.load_workflow(File.join(ROOT, '.github/workflows/release.yml'))
    code = ReleasePolicy.named(workflow.fetch('jobs').fetch(job), step_name).fetch('run')
    assert_equal expected, Digest::SHA256.hexdigest(code), 'review changed run block before allowing offline execution'
    code
  end

  def execute(code, env, dir)
    Open3.capture3(env, '/bin/bash', '--noprofile', '--norc', '-e', '-o', 'pipefail', '-c', code,
                   chdir: dir, unsetenv_others: true)
  end

  def version_decision(code, repo:, event:, ref:, name:, key: '', input: '')
    Dir.mktmpdir('livewall-version-policy-') do |dir|
      output = File.join(dir, 'output')
      File.write(output, '')
      env = {'PATH' => '', 'LC_ALL' => 'C', 'HOME' => dir,
             'GITHUB_EVENT_NAME' => event, 'GITHUB_REF' => ref, 'GITHUB_REF_NAME' => name,
             'GITHUB_REPOSITORY' => repo, 'SPARKLE_PUBLIC_KEY' => key,
             'INPUT_VERSION' => input, 'GITHUB_OUTPUT' => output}
      _, _, status = execute(code, env, dir)
      if status.success?
        lines = File.readlines(output, chomp: true)
        assert_equal 3, lines.length
        lines.map { |line| line.split('=', 2) }.to_h
      else
        assert_empty File.read(output), 'rejected version must not publish job outputs'
        nil
      end
    end
  end

  def test_actual_reviewed_version_block_decision_matrix
    code = reviewed_script('release', 'Version', VERSION_DIGEST)
    signed = {'value' => '2.4.0', 'sparkle' => 'true', 'unsigned' => 'false'}
    forked = ->(v) { {'value' => v, 'sparkle' => 'false', 'unsigned' => 'true'} }
    dev = {'value' => '0.0.0-dev', 'sparkle' => 'false', 'unsigned' => 'false'}
    def push(repo, tag = 'v2.4.0', key = '')
      {repo: repo, event: 'push', ref: "refs/tags/#{tag}", name: tag, key: key}
    end
    def manual(repo, input = '', key = '', ref = 'refs/heads/main')
      {repo: repo, event: 'workflow_dispatch', ref: ref, name: ref.split('/').last, key: key, input: input}
    end
    cases = [
      [push(CANONICAL, 'v2.4.0', 'synthetic-public'), signed],
      [push(CANONICAL), nil],
      [push(CANONICAL, 'v2.4.0-rc.1', 'synthetic-public'), nil],
      [push(CANONICAL, 'v02.4.0', 'synthetic-public'), nil],
      [push(CANONICAL, 'v1234567890.4.0', 'synthetic-public'), nil],
      [push(CANONICAL, "v2.4.0\nunsigned=true", 'synthetic-public'), nil],
      [manual(CANONICAL, '', 'synthetic-public'), dev],
      [manual(CANONICAL, '', 'synthetic-public', 'refs/tags/v2.4.0'), dev],
      [manual(CANONICAL, '2.4.0', 'synthetic-public'), nil],
      [manual(CANONICAL, '2.4.0'), nil],
      [push(FORK_REPO), forked.call('2.4.0')],
      [push(FORK_REPO, 'v2.4.0-rc.1+build.2'), forked.call('2.4.0-rc.1+build.2')],
      [push(FORK_REPO, 'v2.4.0', 'synthetic-public'), nil],
      [push(FORK_REPO, 'v2.4.0/unsafe'), nil],
      [manual(FORK_REPO, 'v2.4.0'), forked.call('2.4.0')],
      [manual(FORK_REPO, '2.4.0-rc.1'), forked.call('2.4.0-rc.1')],
      [manual(FORK_REPO, ''), dev],
      [manual(FORK_REPO, '', 'synthetic-public'), dev],
      [manual(FORK_REPO, '2.4.0', 'synthetic-public'), nil],
      [manual(FORK_REPO, "2.4.0\nsparkle=true"), nil],
      [push(CANONICAL, 'v2.4.0', 'synthetic-public').merge(ref: 'refs/heads/main'), nil],
      [push(CANONICAL, 'v2.4.0', 'synthetic-public').merge(event: 'pull_request'), nil],
    ]
    cases.each do |input, expected|
      observed = version_decision(code, **input)
      expected.nil? ? assert_nil(observed, input.inspect) : assert_equal(expected, observed, input.inspect)
    end
  end

  def executable(path, text)
    File.write(path, text)
    File.chmod(0o700, path)
  end

  def fork_fixture(code, patch, fault)
    Dir.mktmpdir('livewall-fork-policy-') do |dir|
      bin = File.join(dir, 'bin')
      candidate = File.join(dir, 'build/release-candidate')
      FileUtils.mkdir_p([bin, candidate])
      # Only explicitly selected local verification helpers. Real gh/git and
      # network tools are absent from PATH; stubs cannot publish anything.
      %w[wc grep shasum].each do |name|
        path = ["/usr/bin/#{name}", "/bin/#{name}"].find { |p| File.executable?(p) }
        raise "missing local fixture helper #{name}" unless path
        File.symlink(path, File.join(bin, name))
      end
      executable(File.join(bin, 'git'), <<~'SH')
        #!/bin/bash
        case "$*" in
          'rev-parse HEAD') printf '%s\n' "$MOCK_HEAD";;
          'rev-parse --verify refs/tags/'*) [[ -n "$MOCK_TAG" ]] || exit 1; printf '%s\n' "$MOCK_TAG";;
          *) exit 91;;
        esac
      SH
      executable(File.join(bin, 'gh'), <<~'SH')
        #!/bin/bash
        printf '%s\n' "$*" >> "$MOCK_LOG"
        [[ "$1" == release ]] || exit 92
        case "$2" in
          view) [[ "$MOCK_EXISTS" == 1 ]];;
          create) exit 0;;
          *) exit 93;;
        esac
      SH
      env = {'PATH' => bin, 'HOME' => dir, 'LC_ALL' => 'C', 'GH_TOKEN' => 'fixture-only',
             'GITHUB_REPOSITORY' => FORK_REPO, 'GH_REPO' => FORK_REPO, 'SPARKLE_PUBLIC_KEY' => '',
             'GITHUB_SHA' => SHA, 'GITHUB_EVENT_NAME' => 'push', 'GITHUB_REF' => 'refs/tags/v2.4.0',
             'VERSION' => '2.4.0', 'INPUT_VERSION' => '', 'MOCK_HEAD' => SHA, 'MOCK_TAG' => SHA,
             'MOCK_EXISTS' => '0', 'MOCK_LOG' => File.join(dir, 'gh.log')}.merge(patch)
      archives = {'LiveWall-macOS.zip' => 'synthetic zip bytes', 'LiveWall.dmg' => 'synthetic dmg bytes'}
      archives.each { |name, content| File.write(File.join(candidate, name), content) }
      File.write(File.join(candidate, 'notes.md'), 'fixture notes')
      manifest = archives.map { |name, content| "#{Digest::SHA256.hexdigest(content)}  #{name}\n" }.join
      File.write(File.join(candidate, 'SHA256SUMS.txt'), manifest)
      case fault
      when :checksum then File.write(File.join(candidate, 'LiveWall.dmg'), 'corrupt synthetic content')
      when :extra_manifest_line then File.open(File.join(candidate, 'SHA256SUMS.txt'), 'a') { |f| f << manifest.lines.first }
      when :symlink then File.delete(File.join(candidate, 'LiveWall.dmg')); File.symlink('LiveWall-macOS.zip', File.join(candidate, 'LiveWall.dmg'))
      when :missing then File.delete(File.join(candidate, 'notes.md'))
      when nil then nil
      else raise 'unknown synthetic fault'
      end
      _, _, status = execute(code, env, dir)
      log = File.exist?(env['MOCK_LOG']) ? File.readlines(env['MOCK_LOG'], chomp: true) : []
      [status.success?, log.select { |line| line.start_with?('release create ') }]
    end
  end

  def test_actual_reviewed_unsigned_publisher_refuses_unsafe_inputs_without_remote
    code = reviewed_script('publish-unsigned', ReleasePolicy::FORK, FORK_DIGEST)
    manual = {'GITHUB_EVENT_NAME' => 'workflow_dispatch', 'GITHUB_REF' => 'refs/heads/main',
              'INPUT_VERSION' => 'v2.4.0', 'MOCK_TAG' => ''}
    cases = [
      [{}, nil, true],
      [manual, nil, true],
      [manual.merge('MOCK_TAG' => SHA), nil, true],
      [{'GITHUB_REPOSITORY' => CANONICAL, 'GH_REPO' => CANONICAL}, nil, false],
      [{'SPARKLE_PUBLIC_KEY' => 'synthetic-public'}, nil, false],
      [{'MOCK_HEAD' => OTHER}, nil, false],
      [{'MOCK_TAG' => OTHER}, nil, false],
      [{'MOCK_TAG' => ''}, nil, false],
      [{'GITHUB_REF' => 'refs/tags/v2.4.1'}, nil, false],
      [{'GITHUB_EVENT_NAME' => 'pull_request'}, nil, false],
      [{'VERSION' => "2.4.0\nunsafe"}, nil, false],
      [manual.merge('INPUT_VERSION' => '2.4.1'), nil, false],
      [manual.merge('GITHUB_REF' => 'refs/tags/v2.4.1'), nil, false],
      [{'MOCK_EXISTS' => '1'}, nil, false],
      [{}, :checksum, false],
      [{}, :extra_manifest_line, false],
      [{}, :symlink, false],
      [{}, :missing, false],
    ]
    cases.each do |patch, fault, expected|
      ok, creates = fork_fixture(code, patch, fault)
      assert_equal expected, ok, [patch, fault].inspect
      if expected
        assert_equal 1, creates.length
        assert_includes creates.first, 'release create v2.4.0 LiveWall-macOS.zip LiveWall.dmg SHA256SUMS.txt'
        verify_tag = patch.fetch('MOCK_TAG', SHA) != ''
        assert_equal verify_tag, creates.first.include?('--verify-tag')
      else
        assert_empty creates, "refused fixture reached fake create: #{[patch, fault].inspect}"
      end
    end
  end
end

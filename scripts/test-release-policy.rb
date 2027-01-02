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
  VALIDATE = 'Validate trusted tag and source'.freeze
  META = 'Verify artifact metadata before downloads'.freeze
  COLLECT = 'Collect exact raw release artifacts'.freeze
  PREPARE_TOOL = 'Prepare pinned signing tool before key'.freeze
  PRIOR = 'Read pinned prior stable release asset'.freeze
  PRECHECK = 'Independently verify raw publisher proof before key'.freeze
  ASSEMBLE = 'Verify full publisher proof and assemble exact assets'.freeze
  CLEANUP = 'Cleanup pinned signing tool'.freeze
  BUILD_RAW = 'Prepare raw release asset uploads'.freeze
  PROOF_RAW = 'Prepare raw publisher proof upload'.freeze
  APPCAST_RAW = 'Prepare raw signed appcast upload'.freeze
  BUILD_LEGACY_IF = "${{ steps.version.outputs.sparkle != 'true' }}".freeze
  UPLOAD_PIN = 'actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9'.freeze
  DOWNLOAD_PIN = 'actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333'.freeze
  CHECKOUT_PIN = 'actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1'.freeze
  RAW_FILES = {'ZIP' => ['zip', 'LiveWall-macOS.zip'], 'DMG' => ['dmg', 'LiveWall.dmg'],
               'SUMS' => ['sums', 'SHA256SUMS.txt'], 'NOTES' => ['notes', 'notes.md'],
               'PROOF' => ['proof', 'validated-release-proof.json'], 'APPCAST' => ['appcast', 'appcast.xml']}.freeze
  BUILD_SLOTS = %w[ZIP DMG SUMS NOTES].freeze
  BUILD_ACTIVATION = 'Require production updater activation'.freeze
  SIGNER_ACTIVATION = 'Independently verify production updater activation'.freeze
  BUILD_ACTIVATION_IF = "${{ steps.version.outputs.sparkle == 'true' }}".freeze
  ACTIVATION_COMMAND = 'bash scripts/assert-production-updater.sh'.freeze
  DMG = 'Validate package and create publisher proof'.freeze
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
    require_policy(step['run'].is_a?(String) && step['run'].lines.first.to_s.strip == 'set -euo pipefail',
                   'trust step lacks fail-fast shell before commands')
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
      'PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-sparkle-target-policy.py -v',
      'PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-sparkle-dmg-policy.py -v',
      'PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-sparkle-publisher-proof.py -v',
      'PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-sparkle-release-transport.py -v',
      'PYTHONDONTWRITEBYTECODE=1 python3 scripts/test-qa-full-staging-feed-stress.py -v',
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

  def expr(body)
    "${{ #{body} }}"
  end

  def raw_upload(job, name, id, logical, directory, condition = nil)
    step = named(job, name)
    expected = {'name' => name, 'id' => id, 'uses' => UPLOAD_PIN,
                'with' => {'path' => "#{expr('runner.temp')}/#{directory}/livewall-#{expr('github.run_id')}-#{expr('github.run_attempt')}-#{logical}",
                           'archive' => false, 'overwrite' => false, 'if-no-files-found' => 'error'}}
    expected['if'] = condition unless condition.nil?
    require_policy(step == expected, 'raw upload must use exact immutable attempt-specific basename and pin')
  end

  def raw_download(job, stage, slot)
    slug, = RAW_FILES.fetch(slot)
    ref = if slot == 'PROOF'
            'needs.validate-sparkle.outputs.proof_id'
          elsif slot == 'APPCAST'
            'needs.sign-sparkle.outputs.appcast_id'
          else
            "needs.release.outputs.#{slug}_id"
          end
    step = named(job, "Download exact raw #{slot}")
    require_policy(step == {'name' => "Download exact raw #{slot}", 'uses' => DOWNLOAD_PIN,
                            'with' => {'artifact-ids' => expr(ref),
                                       'path' => "#{expr('runner.temp')}/livewall-release-#{stage}/in/#{slug}",
                                       'skip-decompress' => true, 'digest-mismatch' => 'error'}},
                   'raw download must use one exact ID, private slot, no decompression and fatal digest mismatch')
  end

  def public_signed_env(stage)
    env = {'VERSION' => expr('needs.release.outputs.version'),
           'SPARKLE_PUBLIC_KEY' => expr('vars.LIVEWALL_SPARKLE_PUBLIC_KEY'),
           'BUILD_ATTEMPT' => expr('needs.release.outputs.build_attempt')}
    BUILD_SLOTS.each do |slot|
      slug, = RAW_FILES.fetch(slot)
      env["#{slot}_ID"] = expr("needs.release.outputs.#{slug}_id")
      env["#{slot}_DIGEST"] = expr("needs.release.outputs.#{slug}_digest")
    end
    unless stage == 'validator'
      env.merge!('PROOF_ATTEMPT' => expr('needs.validate-sparkle.outputs.proof_attempt'),
                 'PROOF_ID' => expr('needs.validate-sparkle.outputs.proof_id'),
                 'PROOF_DIGEST' => expr('needs.validate-sparkle.outputs.proof_digest'),
                 'PROOF_SHA256' => expr('needs.validate-sparkle.outputs.proof_sha256'))
    end
    if stage == 'publisher'
      env.merge!('SIGN_ATTEMPT' => expr('needs.sign-sparkle.outputs.sign_attempt'),
                 'APPCAST_ID' => expr('needs.sign-sparkle.outputs.appcast_id'),
                 'APPCAST_DIGEST' => expr('needs.sign-sparkle.outputs.appcast_digest'),
                 'APPCAST_SHA256' => expr('needs.sign-sparkle.outputs.appcast_sha256'))
      %w[TAG COMMIT BUILD ASSET_ID SHA256].each do |field|
        env["PRIOR_#{field}"] = expr("needs.sign-sparkle.outputs.prior_#{field.downcase}")
      end
    end
    env
  end

  def gh_env
    {'GH_TOKEN' => expr('github.token'), 'GH_REPO' => expr('github.repository')}
  end

  def prior_env
    env = {'DIST' => expr('steps.prepare_tool.outputs.dist')}
    %w[TAG COMMIT BUILD ASSET_ID SHA256].each do |field|
      env["PRIOR_#{field}"] = expr("steps.prior.outputs.prior_#{field.downcase}")
    end
    env
  end

  def exact_shell(step, lines, env: nil)
    strict_step(step)
    require_policy(step.fetch('run').lines.map(&:strip) == lines, 'trust helper command changed')
    require_policy(env.nil? ? !step.key?('env') : step['env'] == env, 'trust step environment widened')
  end

  def check_activation(step)
    exact_shell(step, [
      'set -euo pipefail',
      '[[ "$GITHUB_EVENT_NAME" == push && "$GITHUB_REPOSITORY" == BelHetile/LiveWall && "$GITHUB_REF" == refs/tags/v* && "$(git rev-parse HEAD)" == "$GITHUB_SHA" && "$(git rev-parse "$GITHUB_REF^{commit}")" == "$GITHUB_SHA" ]] || { echo "Activation assertion checkout mismatch." >&2; exit 1; }',
      'git ls-files --error-unmatch crates/app/src/updater.rs crates/app/src/updater/activation.rs scripts/assert-production-updater.rs scripts/assert-production-updater.sh >/dev/null',
      'git diff --quiet HEAD -- crates/app/src/updater.rs crates/app/src/updater/activation.rs scripts/assert-production-updater.rs scripts/assert-production-updater.sh || { echo "Activation assertion sources changed." >&2; exit 1; }',
      ACTIVATION_COMMAND
    ])
  end

  def check_trust_tag(step)
    strict_step(step)
    require_policy(step['env'] == gh_env, 'tag validation token scope changed')
    ordered(step.fetch('run'), [
      '"$GITHUB_EVENT_NAME" == push && "$GITHUB_REPOSITORY" == BelHetile/LiveWall',
      '"$GITHUB_REF" == "refs/tags/$TAG"', 'git rev-parse HEAD', 'refs/tags/$TAG^{commit}',
      'Cargo.toml', 'git fetch --no-tags --no-recurse-submodules origin refs/heads/main',
      'git merge-base --is-ancestor "$GITHUB_SHA" refs/remotes/origin/main',
      'gh release view "$TAG"'
    ], 'signed tag/source validation')
  end

  def check_common_proof_args(script)
    ordered(script, [
      '--source-commit "$GITHUB_SHA"', '--run-id "$GITHUB_RUN_ID"', '--run-attempt "$GITHUB_RUN_ATTEMPT"',
      '--tag "$TAG"', '--expected-build "$BUILD"', '--expected-public-key "$SPARKLE_PUBLIC_KEY"',
      '--artifact-ref LiveWall-macOS.zip "$ZIP_ID" "$ZIP_DIGEST"',
      '--artifact-ref LiveWall.dmg "$DMG_ID" "$DMG_DIGEST"',
      '--artifact-ref SHA256SUMS.txt "$SUMS_ID" "$SUMS_DIGEST"',
      '--artifact-ref notes.md "$NOTES_ID" "$NOTES_DIGEST"'
    ], 'exact trusted publisher context and raw artifact references')
  end

  def check_receipt_args(script)
    check_common_proof_args(script)
    ordered(script, [
      '--publisher-proof "$ROOT/proof/validated-release-proof.json"',
      '--expected-proof-sha256 "$PROOF_SHA256"', '--candidate-dir "$ROOT/candidate"', '"${COMMON[@]}"'
    ], 'exact validator receipt')
  end

  def check_prior_args(script)
    ordered(script, [
      '--previous-tag "$PRIOR_TAG"', '--previous-commit "$PRIOR_COMMIT"',
      '--previous-version "${PRIOR_TAG#v}"', '--previous-build "$PRIOR_BUILD"',
      '[[ -n "$PRIOR_ASSET_ID" ]]', '[[ -n "$PRIOR_SHA256" ]]',
      '--previous-appcast "$ROOT/prior/appcast.xml"', '--previous-asset-id "$PRIOR_ASSET_ID"',
      '--previous-appcast-sha256 "$PRIOR_SHA256"', '[[ -z "$PRIOR_SHA256" ]]'
    ], 'exact pinned prior release argument selection')
  end

  def check_signed_stage(job, stage, slots, after, activation: false)
    begin_names = [nil, VALIDATE]
    begin_names << SIGNER_ACTIVATION if activation
    expected_names = begin_names + [META] + slots.map { |slot| "Download exact raw #{slot}" } + [COLLECT] + after
    require_policy(steps(job).map { |s| s['name'] } == expected_names, 'signed stage ordering or steps changed')
    require_policy(steps(job).first == {'uses' => CHECKOUT_PIN,
                                        'with' => {'fetch-depth' => 0, 'persist-credentials' => false}},
                   'signed stage checkout pin or credentials changed')
    check_trust_tag(named(job, VALIDATE))
    check_activation(named(job, SIGNER_ACTIVATION)) if activation
    exact_shell(named(job, META), ['set -euo pipefail', "python3 scripts/sparkle-release-transport.py metadata --stage #{stage}"], env: gh_env)
    slots.each { |slot| raw_download(job, stage, slot) }
    exact_shell(named(job, COLLECT), ['set -euo pipefail', "python3 scripts/sparkle-release-transport.py collect --stage #{stage}"])
    require_policy(job['env'] == public_signed_env(stage), 'signed stage public environment widened or changed')
  end


  def check_release(workflow)
    require_policy(workflow['permissions'] == {'contents' => 'read'}, 'release workflow default not read-only')
    triggers = workflow['on'] || workflow[true] # Psych 1.1 may parse on as boolean.
    require_policy(triggers.is_a?(Hash) && triggers.keys.sort == %w[push workflow_dispatch], 'unexpected release trigger')
    require_policy(triggers['push'] == {'tags' => ['v*']}, 'release push must be tags only')
    require_policy(workflow['concurrency'] == {'group' => 'livewall-release', 'cancel-in-progress' => false},
                   'release concurrency/cancellation may interrupt publication')
    require_policy(workflow['env'] == {'CARGO_INCREMENTAL' => '0', 'CARGO_PROFILE_DEV_DEBUG' => '0', 'CARGO_PROFILE_TEST_DEBUG' => '0'},
                   'unexpected release-wide environment')
    require_policy(workflow.keys.map { |key| key == true ? 'on' : key }.sort == %w[concurrency env jobs name on permissions],
                   'unexpected release workflow-wide configuration')
    jobs = workflow.fetch('jobs')
    require_policy(jobs.keys.sort == %w[publish-sparkle publish-unsigned release sign-sparkle validate-sparkle], 'unexpected release job')
    build, fork, validator, signer, publisher = %w[release publish-unsigned validate-sparkle sign-sparkle publish-sparkle].map { |name| jobs.fetch(name) }
    require_policy(build['permissions'] == {'contents' => 'read'}, 'build job can write repository')
    require_policy(!build.key?('environment') && !build.key?('env'), 'build job may access deployment environment or unexpected variables')
    require_policy(!build.key?('if'), 'build job can skip required validation')
    [build, fork, validator, signer, publisher].each { |job| pinned_actions(job, require_no_checkout_credentials: true) }

    build_script = steps(build).map { |s| s['run'].to_s }.join("\n")
    require_policy(!build_script.match?(/\bgh\s+release\s+(create|edit|upload|delete)\b/), 'read-only build publishes release')
    names = steps(build).map { |s| s['name'] }
    require_fixture_step(build)
    required_order = ['Version', 'Toolchain', BUILD_ACTIVATION, 'Format', 'Offline release policy and probe fixtures', 'Lint (including opt-in native test targets)',
                      'Unit and offline integration tests', 'Installer rollback fixtures',
                      'Compile native E2E tests (never run against the CI desktop)',
                      'Build LiveWall.app', 'Sparkle package and offline signed-update fixtures',
                      'Check the bundle', 'Package', 'Release notes', 'Upload build', BUILD_RAW] + BUILD_SLOTS.map { |slot| "Upload raw #{slot}" }
    indices = required_order.map { |name| names.index(name) }
    require_policy(!indices.include?(nil) && indices == indices.sort && indices.uniq == indices, 'build gate/test order changed')
    required_order.each do |name|
      step = named(build, name)
      if name == BUILD_ACTIVATION
        require_policy(step['if'] == BUILD_ACTIVATION_IF && !step['continue-on-error'] && !step.key?('env'),
                       'official activation assertion may be skipped or receive credentials')
        require_policy(step.fetch('run').lines.map(&:strip) == ['set -euo pipefail', ACTIVATION_COMMAND],
                       'official activation assertion command changed')
      elsif name == 'Upload build'
        require_policy(step['if'] == BUILD_LEGACY_IF && !step['continue-on-error'], 'legacy build artifact condition changed')
      elsif name == BUILD_RAW || name.start_with?('Upload raw ')
        require_policy(step['if'] == BUILD_ACTIVATION_IF && !step['continue-on-error'], 'signed raw artifact condition changed')
      else
        require_policy(!step.key?('if') && !step['continue-on-error'], 'build validation may skip or ignore failure')
      end
    end
    exact_shell(named(build, 'Package'), [
      'set -euo pipefail',
      'cd build',
      'ditto -c -k --norsrc --noextattr --keepParent LiveWall.app LiveWall-macOS.zip',
      'python3 ../scripts/sparkle-appcast.py --verify-built-zip --app LiveWall.app --archive LiveWall-macOS.zip',
      'mkdir dmg',
      'ditto LiveWall.app dmg/LiveWall.app',
      'ln -s /Applications dmg/Applications',
      'hdiutil create -volname LiveWall -srcfolder dmg -ov -format UDZO LiveWall.dmg',
      'shasum -a 256 LiveWall-macOS.zip LiveWall.dmg > SHA256SUMS.txt',
      'cat SHA256SUMS.txt'
    ])
    version = named(build, 'Version').fetch('run')
    require_policy(version.include?('[[ -n "$SPARKLE_PUBLIC_KEY" ]]') &&
                   version.include?('"$GITHUB_REPOSITORY" != BelHetile/LiveWall && -z "$SPARKLE_PUBLIC_KEY"') &&
                   version.include?('"$GITHUB_EVENT_NAME" == push && "$GITHUB_REF" == refs/tags/v*'),
                   'canonical release/version fail-closed checks missing')
    output = named(build, 'Upload build')
    require_policy(output['uses'] == UPLOAD_PIN && output['with'].keys.sort == %w[if-no-files-found name path] &&
                   output['with']['if-no-files-found'] == 'error', 'legacy artifact upload scope changed')
    require_policy(output['with']['path'].split.sort == %w[build/LiveWall-macOS.zip build/LiveWall.dmg build/SHA256SUMS.txt build/notes.md].sort,
                   'unexpected artifact upload contents')
    require_policy(output['with']['name'] == 'LiveWall-${{ steps.version.outputs.value }}', 'legacy artifact identity mismatch')
    prepare = named(build, BUILD_RAW)
    require_policy(prepare['run'].lines.map(&:strip) ==
                   ['set -euo pipefail', 'python3 scripts/sparkle-release-transport.py prepare-upload --stage build'] &&
                   !prepare.key?('env'), 'raw build preparation changed')
    build_outputs = {'version' => expr('steps.version.outputs.value'), 'sparkle' => expr('steps.version.outputs.sparkle'),
                     'unsigned' => expr('steps.version.outputs.unsigned'), 'build_attempt' => expr('github.run_attempt')}
    BUILD_SLOTS.each do |slot|
      slug, logical = RAW_FILES.fetch(slot)
      raw_upload(build, "Upload raw #{slot}", "upload_#{slug}", logical, 'livewall-release-build-out', BUILD_ACTIVATION_IF)
      build_outputs["#{slug}_id"] = expr("steps.upload_#{slug}.outputs.artifact-id")
      build_outputs["#{slug}_digest"] = expr("steps.upload_#{slug}.outputs.artifact-digest")
    end
    require_policy(build['outputs'] == build_outputs, 'build artifact ID/digest/attempt output changed')

    require_policy(fork['needs'] == 'release' && fork['if'] == FORK_IF, 'unsigned fork publication gate widened')
    require_policy(fork['permissions'] == {'contents' => 'write'} && !fork.key?('environment') && !fork.key?('env'),
                   'unsigned fork permissions or environment widened')
    downloader = steps(fork).select { |step| step['uses'].to_s.start_with?('actions/download-artifact@') }
    require_policy(downloader.length == 1 && downloader.first['uses'] == DOWNLOAD_PIN, 'legacy fork download pin changed')
    require_policy(downloader.first['with'] == {'name' => 'LiveWall-${{ needs.release.outputs.version }}', 'path' => 'build/release-candidate'},
                   'legacy fork artifact identity/path mismatch')
    fork_run = steps(fork).select { |s| s['run'] }
    require_policy(fork_run.map { |s| s['name'] } == [FORK], 'fork publisher runs unexpected code')
    strict_step(fork_run.first)
    ordered(fork_run.first['run'], ['"$GITHUB_REPOSITORY" != BelHetile/LiveWall && -z "$SPARKLE_PUBLIC_KEY"',
                                   'git rev-parse HEAD', 'refs/tags/$TAG', 'shasum -a 256 -c SHA256SUMS.txt',
                                   'gh release view "$TAG"', 'gh release create "$TAG"'], 'unsigned fork trust checks')

    require_policy(validator['needs'] == 'release' && signer['needs'] == %w[release validate-sparkle] &&
                   publisher['needs'] == %w[release validate-sparkle sign-sparkle],
                   'signed validator/signer/publisher dependency separation changed')
    [validator, signer, publisher].each do |job|
      require_policy(job['if'] == SIGNED_IF && job['runs-on'] == 'macos-15',
                     'signed tag/canonical gate or runner changed')
      steps(job).each do |step|
        next unless step['run']
        permitted = %w[name id env run]
        permitted += ['if'] if step['name'] == CLEANUP
        require_policy((step.keys - permitted).empty?, 'signed stage shell or failure policy widened')
      end
    end
    require_policy(validator.keys.sort == %w[env if needs outputs permissions runs-on steps] &&
                   signer.keys.sort == %w[env environment if needs outputs permissions runs-on steps] &&
                   publisher.keys.sort == %w[env if needs permissions runs-on steps],
                   'signed stage job configuration widened')
    require_policy(validator['permissions'] == {'contents' => 'read', 'actions' => 'read'} &&
                   signer['permissions'] == {'contents' => 'read', 'actions' => 'read'} &&
                   publisher['permissions'] == {'contents' => 'write', 'actions' => 'read'},
                   'validator/signer/publication permissions widened')
    require_policy(!validator.key?('environment') && signer['environment'] == 'sparkle-release' && !publisher.key?('environment'),
                   'protected signing environment must be signer only')
    require_policy(validator['outputs'] == {
      'proof_id' => expr('steps.upload_proof.outputs.artifact-id'),
      'proof_digest' => expr('steps.upload_proof.outputs.artifact-digest'),
      'proof_sha256' => expr('steps.receipt.outputs.sha256'), 'proof_attempt' => expr('github.run_attempt')
    }, 'validator proof artifact identity outputs changed')
    signer_outputs = {'appcast_id' => expr('steps.upload_appcast.outputs.artifact-id'),
                      'appcast_digest' => expr('steps.upload_appcast.outputs.artifact-digest'),
                      'appcast_sha256' => expr('steps.sign.outputs.sha256'), 'sign_attempt' => expr('github.run_attempt')}
    %w[tag commit build asset_id sha256].each { |f| signer_outputs["prior_#{f}"] = expr("steps.prior.outputs.prior_#{f}") }
    require_policy(signer['outputs'] == signer_outputs, 'signed appcast or prior identity outputs changed')

    check_signed_stage(validator, 'validator', BUILD_SLOTS, [DMG, PROOF_RAW, 'Upload raw publisher proof'], activation: true)
    dmg = named(validator, DMG)
    strict_step(dmg)
    require_policy(dmg['id'] == 'receipt' && !dmg.key?('env'), 'manual-install proof must run without key or token environment')
    ordered(dmg.fetch('run'), ['shasum -a 256 LiveWall-macOS.zip LiveWall.dmg', 'cmp -s "$ROOT/expected-sums" "$CANDIDATE/SHA256SUMS.txt"',
                              'scripts/sparkle-appcast.py --preflight-archive', 'ditto -x -k', 'codesign --verify --deep --strict',
                              'lipo -archs', 'plutil -extract CFBundleVersion', 'DIST="$(scripts/sparkle.sh prepare)"',
                              'scripts/sparkle.sh cleanup "$DIST"', '--create-publisher-proof "$ROOT/proof-out/validated-release-proof.json"',
                              '--candidate-dir "$CANDIDATE"', '--app "$APP"', '--official-framework "$DIST/Sparkle.framework"',
                              '--source-root "$GITHUB_WORKSPACE"', 'printf \'sha256=%s\\n\' "$RECEIPT_SHA"'],
            'no-secret package/DMG/layout validation and publisher proof')
    check_common_proof_args(dmg.fetch('run'))
    exact_shell(named(validator, PROOF_RAW), ['set -euo pipefail', 'python3 scripts/sparkle-release-transport.py prepare-upload --stage validator'])
    raw_upload(validator, 'Upload raw publisher proof', 'upload_proof', RAW_FILES['PROOF'][1], 'livewall-release-validator/out')

    check_signed_stage(signer, 'signer', %w[ZIP PROOF], [PREPARE_TOOL, PRIOR, PRECHECK, SIGN, APPCAST_RAW, 'Upload raw signed appcast', CLEANUP], activation: true)
    tool = named(signer, PREPARE_TOOL)
    strict_step(tool)
    require_policy(tool['id'] == 'prepare_tool' && !tool.key?('env'), 'pinned tool preparation may not access credentials')
    ordered(tool.fetch('run'), ['DIST="$(scripts/sparkle.sh prepare)"', 'shasum -a 256 "$DIST/bin/sign_update"',
                               '43c249771bafc3aa581228abae00731a012d324691b8292860896635050be76b',
                               'printf \'dist=%s\\n\' "$DIST"'], 'pinned signer preparation before key')
    prior = named(signer, PRIOR)
    strict_step(prior)
    require_policy(prior['id'] == 'prior' && prior['env'] == gh_env, 'prior asset read token scope changed')
    ordered(prior.fetch('run'), ['gh release view --json tagName --jq .tagName', 'git rev-parse "refs/tags/$PRIOR_TAG^{commit}"',
                                'git merge-base --is-ancestor "$PRIOR_SHA" "$GITHUB_SHA"', 'git rev-list --count "$PRIOR_SHA"',
                                'scripts/sparkle-release-transport.py fetch-prior --stage signer',
                                '--prior-tag "$PRIOR_TAG" --prior-commit "$PRIOR_SHA" --prior-build "$PRIOR_BUILD"'],
            'exact prior stable release asset lookup before key')
    precheck = named(signer, PRECHECK)
    strict_step(precheck)
    require_policy(precheck['id'] == 'precheck' && precheck['env'] == prior_env, 'raw proof precheck may not receive key/token')
    check_receipt_args(precheck.fetch('run'))
    check_prior_args(precheck.fetch('run'))
    ordered(precheck.fetch('run'), ['--check-publisher-proof --sign-tool "$DIST/bin/sign_update"',
                                    '"${PROOF_ARGS[@]}" "${PRIOR_ARGS[@]}"', 'mkdir -m 700 "$ROOT/signed"',
                                    'printf \'build=%s\\n\' "$BUILD"'], 'raw proof and keyless signer precheck')
    sign = named(signer, SIGN)
    strict_step(sign)
    require_policy(sign['id'] == 'sign' && sign['env'] == prior_env.merge(
      'BUILD' => expr('steps.precheck.outputs.build'), 'LIVEWALL_SPARKLE_PRIVATE_KEY' => PRIVATE_REF),
                   'private key environment widened')
    sign_script = sign.fetch('run')
    check_receipt_args(sign_script)
    check_prior_args(sign_script)
    ordered(sign_script, ['set +x', 'set +a', 'unset seed', 'seed="${LIVEWALL_SPARKLE_PRIVATE_KEY:-}"',
                          'unset LIVEWALL_SPARKLE_PRIVATE_KEY', '[[ -n "$seed" ]]',
                          'printf \'%s\' "$seed" | python3 scripts/sparkle-appcast.py "${PROOF_ARGS[@]}" "${PRIOR_ARGS[@]}"',
                          '--sign-tool "$DIST/bin/sign_update" --output "$ROOT/signed/appcast.xml"',
                          'unset seed', 'shasum -a 256 "$ROOT/signed/appcast.xml"', 'printf \'sha256=%s\\n\' "$APPCAST_SHA"'], 'private signing scope')
    require_policy(sign_script.scan('python3 scripts/sparkle-appcast.py').length == 1 &&
                   !sign_script.match?(/\b(?:gh|git|curl|wget|ditto|hdiutil|unzip|tar)\s|scripts\/sparkle\.sh prepare|--app(?:\s|=)|--preflight-archive|--create-publisher-proof/),
                   'key-bearing step runs unrelated tool, network or inner archive parser')
    exact_shell(named(signer, APPCAST_RAW), ['set -euo pipefail', 'python3 scripts/sparkle-release-transport.py prepare-upload --stage signer'])
    raw_upload(signer, 'Upload raw signed appcast', 'upload_appcast', RAW_FILES['APPCAST'][1], 'livewall-release-signer/out')
    cleanup = named(signer, CLEANUP)
    require_policy(cleanup == {'name' => CLEANUP, 'if' => expr("always() && steps.prepare_tool.outcome == 'success'"),
                               'env' => {'DIST' => expr('steps.prepare_tool.outputs.dist')},
                               'run' => "set -euo pipefail\nscripts/sparkle.sh cleanup \"$DIST\"\n"},
                   'pinned tool cleanup key scope or ordering changed')
    [validator, signer].each do |job|
      require_policy(steps(job).none? { |s| s['run'].to_s.match?(/\bgh\s+release\s+(create|edit|upload|delete)\b/) },
                     'read-only signed stage publishes')
    end
    require_policy(steps(signer).none? { |s| s['run'].to_s.match?(/\b(?:ditto|hdiutil|unzip)\s|--preflight-archive|--create-publisher-proof|--app(?:\s|=)/) },
                   'key-bearing signer parses or extracts the inner candidate')

    check_signed_stage(publisher, 'publisher', [*BUILD_SLOTS, 'PROOF', 'APPCAST'], [ASSEMBLE, PUBLISH])
    assemble = named(publisher, ASSEMBLE)
    strict_step(assemble)
    require_policy(!assemble.key?('env'), 'publisher proof assembly unexpected credentials')
    check_receipt_args(assemble.fetch('run'))
    ordered(assemble.fetch('run'), ['--check-publisher-proof-all "${PROOF_ARGS[@]}" --materialize-manual-proof',
                                    'scripts/sparkle-release-transport.py assemble --stage publisher --appcast-sha256 "$APPCAST_SHA256"',
                                    '--check-publisher-proof-all "${PROOF_ARGS[@]}"',
                                    'for FILE in LiveWall-macOS.zip LiveWall.dmg SHA256SUMS.txt notes.md',
                                    'cmp -s "$RAW/$FILE" "$CANDIDATE/$FILE"', '"$APPCAST_SHA256"',
                                    'scripts/sparkle_target_digest.py --verify-release-candidate "$CANDIDATE"'],
            'full raw proof, copied notes/assets and exact signed feed validation')
    publish = named(publisher, PUBLISH)
    strict_step(publish)
    require_policy(publish['env'] == gh_env, 'publisher credential scope changed')
    check_receipt_args(publish.fetch('run'))
    ordered(publish.fetch('run'), ['gh release view --json tagName', 'git rev-parse "refs/tags/$PRIOR_TAG^{commit}"',
                                  'git rev-list --count "$PRIOR_COMMIT"', 'git merge-base --is-ancestor "$PRIOR_COMMIT" "$GITHUB_SHA"',
                                  'git ls-remote --tags origin "refs/tags/$PRIOR_TAG^{}"', '"$PRIOR_REMOTE" == "$PRIOR_COMMIT"',
                                  'scripts/sparkle-release-transport.py recheck-prior --stage publisher',
                                  '--expected-prior-asset-id "$PRIOR_ASSET_ID" --expected-prior-sha256 "$PRIOR_SHA256"',
                                  'git ls-remote --tags', 'gh release view "$TAG"',
                                  '--check-publisher-proof-all', 'cmp -s "$RAW/$FILE" "$CANDIDATE/$FILE"', '"$APPCAST_SHA256"',
                                  'scripts/sparkle_target_digest.py --verify-release-candidate "$CANDIDATE"', 'gh release create "$TAG"',
                                  '--verify-tag --draft', 'gh release download "$TAG"', 'cmp -s "$FILE"',
                                  '--check-publisher-proof-all', 'cmp -s "$RAW/$FILE" "$CANDIDATE/$FILE"', '"$APPCAST_SHA256"',
                                  'scripts/sparkle_target_digest.py" --verify-release-candidate "$CANDIDATE"',
                                  'gh release view --json tagName', 'git rev-parse "refs/tags/$PRIOR_TAG^{commit}"',
                                  'git merge-base --is-ancestor "$PRIOR_COMMIT" "$GITHUB_SHA"',
                                  'git ls-remote --tags origin "refs/tags/$PRIOR_TAG^{}"',
                                  'scripts/sparkle-release-transport.py recheck-prior --stage publisher',
                                  'git ls-remote --tags', 'gh release edit "$TAG" --draft=false --latest'],
            'draft verification before publication')
    refs = references(workflow)
    sign_index = steps(signer).index(sign)
    require_policy(refs == [[['jobs', 'sign-sparkle', 'steps', sign_index, 'env', 'LIVEWALL_SPARKLE_PRIVATE_KEY'], PRIVATE_REF]],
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

  def test_release_notes_route_legacy_upgrades_through_the_installer
    notes = ReleasePolicy.named(release.fetch('jobs').fetch('release'), 'Release notes').fetch('run')
    assert_match(/2\.3\.0 or older, leave LiveWall open/, notes)
    assert_match(/first installation .*LiveWall\.dmg/, notes)
    refute_match(/choose\s+(?:\*\*)?Replace/i, notes)
  end

  def test_privilege_and_secret_scope_cannot_widen
    assert_refused { |d| d['jobs']['release']['permissions']['contents'] = 'write' }
    assert_refused { |d| d['jobs']['release']['env'] = {'LEAK' => ReleasePolicy::PRIVATE_REF} }
    assert_refused { |d| d['jobs']['sign-sparkle']['environment'] = 'unprotected' }
    assert_refused { |d| d['jobs']['validate-sparkle']['environment'] = 'sparkle-release' }
    assert_refused { |d| d['jobs']['publish-sparkle']['environment'] = 'sparkle-release' }
    assert_refused { |d| d['jobs']['sign-sparkle']['permissions']['contents'] = 'write' }
    assert_refused { |d| d['jobs']['validate-sparkle']['permissions']['contents'] = 'write' }
    assert_refused { |d| d['jobs']['sign-sparkle']['steps'][0]['with']['persist-credentials'] = true }
    assert_refused { |d| d['jobs']['publish-sparkle']['steps'][0]['uses'] = 'actions/checkout@main' }
    assert_refused { |d| d['jobs']['publish-sparkle']['steps'].last['env']['LEAK'] = ReleasePolicy::PRIVATE_REF }
    assert_refused { |d| ReleasePolicy.named(d['jobs']['sign-sparkle'], ReleasePolicy::PRECHECK)['env']['LEAK'] = ReleasePolicy::PRIVATE_REF }
  end

  def test_widened_release_event_or_repository_is_refused
    assert_refused { |d| d['jobs']['publish-sparkle']['if'] = '${{ true }}' }
    assert_refused { |d| d['jobs']['sign-sparkle']['if'] = '${{ true }}' }
    assert_refused { |d| d['jobs']['validate-sparkle']['if'] = '${{ true }}' }
    assert_refused { |d| d['jobs']['sign-sparkle']['needs'] = 'release' }
    assert_refused { |d| d['jobs']['publish-sparkle']['needs'] = %w[release validate-sparkle] }
    assert_refused { |d| d['jobs']['publish-unsigned']['if'] = d['jobs']['publish-unsigned']['if'].sub(" != 'BelHetile/LiveWall'", " == 'BelHetile/LiveWall'") }
    assert_refused { |d| (d['on'] || d[true])['pull_request'] = {} }
    assert_refused { |d| (d['on'] || d[true])['push'] = {'branches' => ['main']} }
  end

  def test_validation_never_skipped_and_draft_never_published_early
    assert_refused { |d| ReleasePolicy.named(d['jobs']['release'], 'Unit and offline integration tests')['continue-on-error'] = true }
    assert_refused { |d| ReleasePolicy.named(d['jobs']['publish-sparkle'], ReleasePolicy::VALIDATE)['if'] = '${{ false }}' }
    assert_refused { |d| ReleasePolicy.named(d['jobs']['validate-sparkle'], ReleasePolicy::DMG)['if'] = '${{ false }}' }
    assert_refused { |d| ReleasePolicy.named(d['jobs']['sign-sparkle'], ReleasePolicy::PRECHECK)['continue-on-error'] = true }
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

  def test_production_zip_metadata_or_inventory_refusal_cannot_be_bypassed
    assert_refused do |d|
      s = ReleasePolicy.named(d['jobs']['release'], 'Package')
      s['run'] = s['run'].sub('--norsrc --noextattr', '--sequesterRsrc')
    end
    assert_refused do |d|
      s = ReleasePolicy.named(d['jobs']['release'], 'Package')
      s['run'] = s['run'].sub('python3 ../scripts/sparkle-appcast.py --verify-built-zip', 'true')
    end
  end

  def test_manual_install_proof_cannot_be_removed_skipped_or_moved_after_signing
    assert_refused { |d| d['jobs']['validate-sparkle']['steps'].reject! { |step| step['name'] == ReleasePolicy::DMG } }
    assert_refused { |d| ReleasePolicy.named(d['jobs']['validate-sparkle'], ReleasePolicy::DMG)['continue-on-error'] = true }
    assert_refused { |d| ReleasePolicy.named(d['jobs']['validate-sparkle'], ReleasePolicy::DMG)['env'] = {'GH_TOKEN' => 'fixture-token'} }
    assert_refused do |d|
      steps = d['jobs']['validate-sparkle']['steps']
      dmg = steps.find_index { |step| step['name'] == ReleasePolicy::DMG }
      upload = steps.find_index { |step| step['name'] == ReleasePolicy::PROOF_RAW }
      steps[dmg], steps[upload] = steps[upload], steps[dmg]
    end
    assert_refused do |d|
      step = ReleasePolicy.named(d['jobs']['validate-sparkle'], ReleasePolicy::DMG)
      step['run'] = step['run'].sub('--create-publisher-proof', '--unknown-unverified-dmg')
    end
    ['DIST="$(scripts/sparkle.sh prepare)"', 'scripts/sparkle.sh cleanup "$DIST"',
     '--official-framework "$DIST/Sparkle.framework"', '--source-root "$GITHUB_WORKSPACE"'].each do |required|
      assert_refused do |d|
        step = ReleasePolicy.named(d['jobs']['validate-sparkle'], ReleasePolicy::DMG)
        step['run'] = step['run'].sub(required, 'omitted-layout-proof')
      end
    end
    assert_refused do |d|
      step = ReleasePolicy.named(d['jobs']['sign-sparkle'], ReleasePolicy::SIGN)
      step['run'] = step['run'].sub('shasum -a 256 "$ROOT/signed/appcast.xml"', 'true')
    end
    assert_refused do |d|
      step = ReleasePolicy.named(d['jobs']['publish-sparkle'], ReleasePolicy::PUBLISH)
      proof = 'python3 scripts/sparkle_target_digest.py --verify-release-candidate "$CANDIDATE"'
      step['run'] = step['run'].sub(proof, 'true') + "\n#{proof}\n"
    end
  end

  def test_raw_transport_and_fresh_signer_cannot_fallback_or_skip_checks
    assert_refused { |d| d['jobs']['release']['outputs']['zip_id'] = 'LiveWall-macOS.zip' }
    assert_refused { |d| d['jobs']['release']['outputs'].delete('build_attempt') }
    assert_refused { |d| d['env']['BASH_ENV'] = 'fixture' }
    assert_refused { |d| d['defaults'] = {'run' => {'shell' => 'fixture'}} }
    assert_refused { |d| ReleasePolicy.named(d['jobs']['release'], 'Upload raw ZIP')['with']['archive'] = true }
    assert_refused { |d| ReleasePolicy.named(d['jobs']['release'], 'Upload raw ZIP')['with']['overwrite'] = true }
    assert_refused { |d| ReleasePolicy.named(d['jobs']['release'], 'Upload raw ZIP')['with']['if-no-files-found'] = 'warn' }
    assert_refused { |d| ReleasePolicy.named(d['jobs']['release'], 'Upload raw ZIP')['with']['path'] = 'build/LiveWall-macOS.zip' }
    %w[validate-sparkle sign-sparkle publish-sparkle].each do |job|
      assert_refused { |d| ReleasePolicy.named(d['jobs'][job], 'Download exact raw ZIP')['with']['name'] = 'fallback' }
      assert_refused { |d| ReleasePolicy.named(d['jobs'][job], 'Download exact raw ZIP')['with']['artifact-ids'] = '' }
      assert_refused { |d| ReleasePolicy.named(d['jobs'][job], 'Download exact raw ZIP')['with']['skip-decompress'] = false }
      assert_refused { |d| ReleasePolicy.named(d['jobs'][job], 'Download exact raw ZIP')['with']['digest-mismatch'] = 'warn' }
      assert_refused { |d| ReleasePolicy.named(d['jobs'][job], 'Download exact raw ZIP')['with']['path'] = 'build/release-candidate' }
      assert_refused { |d| ReleasePolicy.named(d['jobs'][job], ReleasePolicy::META)['run'] = 'set -euo pipefail' }
      assert_refused { |d| ReleasePolicy.named(d['jobs'][job], ReleasePolicy::COLLECT)['continue-on-error'] = true }
      assert_refused do |d|
        steps = d['jobs'][job]['steps']
        metadata = steps.index(ReleasePolicy.named(d['jobs'][job], ReleasePolicy::META))
        download = steps.index(ReleasePolicy.named(d['jobs'][job], 'Download exact raw ZIP'))
        steps[metadata], steps[download] = steps[download], steps[metadata]
      end
    end
    assert_refused { |d| d['jobs']['validate-sparkle']['outputs'].delete('proof_sha256') }
    assert_refused { |d| d['jobs']['sign-sparkle']['outputs'].delete('appcast_sha256') }
    assert_refused { |d| d['jobs']['sign-sparkle']['steps'].reject! { |s| s['name'] == ReleasePolicy::PRECHECK } }
    assert_refused { |d| d['jobs']['sign-sparkle']['steps'].reject! { |s| s['name'] == ReleasePolicy::PREPARE_TOOL } }
    assert_refused do |d|
      step = ReleasePolicy.named(d['jobs']['sign-sparkle'], ReleasePolicy::SIGN)
      step['run'] = step['run'].sub('--publisher-proof', '--app')
    end
    assert_refused do |d|
      step = ReleasePolicy.named(d['jobs']['sign-sparkle'], ReleasePolicy::SIGN)
      step['run'] = step['run'].sub('--previous-commit "$PRIOR_COMMIT"', '--previous-commit invalid')
    end
    assert_refused do |d|
      step = ReleasePolicy.named(d['jobs']['sign-sparkle'], ReleasePolicy::SIGN)
      step['run'] = step['run'].sub("unset seed\nAPPCAST_SHA=", "gh release view\nunset seed\nAPPCAST_SHA=")
    end
    assert_refused do |d|
      step = ReleasePolicy.named(d['jobs']['publish-sparkle'], ReleasePolicy::PUBLISH)
      step['run'] = step['run'].sub('--expected-prior-asset-id "$PRIOR_ASSET_ID"', '--expected-prior-asset-id invalid')
    end
    assert_refused do |d|
      step = ReleasePolicy.named(d['jobs']['publish-sparkle'], ReleasePolicy::ASSEMBLE)
      step['run'] = step['run'].sub('--appcast-sha256 "$APPCAST_SHA256"', '--appcast-sha256 invalid')
    end
  end

  def test_production_activation_gate_cannot_be_bypassed_or_leak_into_fork
    build = 'release'
    signed = 'sign-sparkle'
    assert_refused { |d| d['jobs']['validate-sparkle']['steps'].reject! { |s| s['name'] == ReleasePolicy::SIGNER_ACTIVATION } }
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
    refute_match(/const PRODUCTION_INSTALL_/, runtime)
    activation = File.read(File.join(ROOT, 'crates/app/src/updater/activation.rs'))
    refute_match(/(?:option_)?env!|std::env/, activation)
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

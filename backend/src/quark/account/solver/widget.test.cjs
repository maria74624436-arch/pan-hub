const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { join } = require('node:path');
const { runInNewContext } = require('node:vm');

test('late callbacks from the primary scene cannot replace the backup proof or instance', () => {
  const window = {};
  runInNewContext(readFileSync(join(__dirname, 'widget.js'), 'utf8'), { window });
  let observed;
  let originalCalls = 0;
  window.initAliyunCaptcha = options => { observed = options; };
  window.initAliyunCaptcha({ SceneId: 'primary', success() { originalCalls++; } });
  const primary = observed;
  window.__quarkExpectedScene = 'backup';
  window.initAliyunCaptcha({ SceneId: 'backup' });
  const backup = observed;
  backup.getInstance('current-instance');
  primary.getInstance('stale-instance');
  primary.success('stale-proof');
  primary.fail({ verifyCode: 'F001' });
  assert.equal(window.__quarkProof, null);
  assert.equal(window.__quarkFailure, null);
  assert.equal(window.__quarkInstance, 'current-instance');
  assert.equal(originalCalls, 1);
  backup.success('current-proof');
  assert.equal(window.__quarkProof, 'current-proof');
});

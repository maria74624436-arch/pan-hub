// Observe the official page's SDK callbacks without creating a second widget.
(() => {
  window.__quarkProof = null;
  window.__quarkFailure = null;
  let initialize;
  const failure = (kind, result) => {
    const value = result?.verifyCode || result?.code;
    const code = typeof value === 'string' && /^[A-Za-z0-9_-]{1,64}$/.test(value) ? value : null;
    window.__quarkFailure = { kind, code };
  };
  Object.defineProperty(window, 'initAliyunCaptcha', {
    configurable: true,
    get: () => initialize,
    set: original => {
      initialize = function (options) {
        const active = () => !window.__quarkExpectedScene || window.__quarkExpectedScene === options.SceneId;
        const success = options.success;
        const fail = options.fail;
        const onError = options.onError;
        const getInstance = options.getInstance;
        options.success = function (proof) {
          if (active() && typeof proof === 'string' && proof) window.__quarkProof = proof;
          return success?.apply(this, arguments);
        };
        options.fail = function (result) {
          if (active()) failure('rejected', result);
          return fail?.apply(this, arguments);
        };
        options.onError = function (result) {
          if (active()) failure('load', result);
          return onError?.apply(this, arguments);
        };
        options.getInstance = function (instance) {
          if (active()) {
            window.__quarkInstance = instance;
            window.__quarkReadyAt = Date.now() + 2100;
          }
          return getInstance?.apply(this, arguments);
        };
        return original.apply(this, arguments);
      };
    },
  });
})();

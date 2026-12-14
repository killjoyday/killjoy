// Load the shared config from the Electron project that invokes the builder.
const { build } = require(process.cwd() + '/package.json')
module.exports = {
  ...build,
  mac: {
    category: 'public.app-category.productivity',
    minimumSystemVersion: '13.0',
    icon: 'icon.png',
    target: ['dir'],
    // Local builds only. Never look up a developer identity or submit to Apple.
    identity: '-',
    hardenedRuntime: false,
    notarize: false,
  },
}

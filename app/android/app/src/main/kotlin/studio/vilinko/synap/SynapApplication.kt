package studio.vilinko.synap

import android.app.Application
import android.content.ComponentName
import android.content.pm.PackageManager
import android.content.res.Configuration

class SynapApplication : Application() {
    private var nightMode = Configuration.UI_MODE_NIGHT_UNDEFINED

    override fun onCreate() {
        super.onCreate()
        refreshLauncherIcon(resources.configuration)
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        refreshLauncherIcon(newConfig)
    }

    private fun refreshLauncherIcon(configuration: Configuration) {
        val currentMode = configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK
        if (nightMode == currentMode) return
        nightMode = currentMode

        // Both states keep the launcher activity enabled. Changing its explicit
        // setting asks launchers to reload the night-qualified icon resource.
        val activity = ComponentName(this, MainActivity::class.java)
        val enabledState = packageManager.getComponentEnabledSetting(activity)
        val updatedState = if (enabledState == PackageManager.COMPONENT_ENABLED_STATE_ENABLED) {
            PackageManager.COMPONENT_ENABLED_STATE_DEFAULT
        } else {
            PackageManager.COMPONENT_ENABLED_STATE_ENABLED
        }
        packageManager.setComponentEnabledSetting(
            activity,
            updatedState,
            PackageManager.DONT_KILL_APP,
        )
    }
}

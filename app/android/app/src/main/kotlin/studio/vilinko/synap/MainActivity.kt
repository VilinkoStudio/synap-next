package studio.vilinko.synap

import android.os.Build
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

class MainActivity : FlutterActivity() {
    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "studio.vilinko.synap/colors")
            .setMethodCallHandler { call, result ->
                when {
                    call.method != "getThemeColors" -> result.notImplemented()
                    Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE -> result.success(null)
                    else -> result.success(
                        mapOf(
                            "surfaceLight" to getColor(android.R.color.system_surface_light),
                            "surfaceDark" to getColor(android.R.color.system_surface_dark),
                            "backgroundLight" to getColor(android.R.color.system_background_light),
                            "backgroundDark" to getColor(android.R.color.system_background_dark),
                            "surfaceVariantLight" to getColor(android.R.color.system_surface_variant_light),
                            "surfaceVariantDark" to getColor(android.R.color.system_surface_variant_dark),
                            "surfaceContainerLight" to getColor(android.R.color.system_surface_container_light),
                            "surfaceContainerDark" to getColor(android.R.color.system_surface_container_dark),
                            "onSurfaceLight" to getColor(android.R.color.system_on_surface_light),
                            "onSurfaceDark" to getColor(android.R.color.system_on_surface_dark),
                            "onSurfaceVariantLight" to getColor(android.R.color.system_on_surface_variant_light),
                            "onSurfaceVariantDark" to getColor(android.R.color.system_on_surface_variant_dark),
                            "primaryLight" to getColor(android.R.color.system_primary_light),
                            "primaryDark" to getColor(android.R.color.system_primary_dark),
                            "secondaryLight" to getColor(android.R.color.system_secondary_light),
                            "secondaryDark" to getColor(android.R.color.system_secondary_dark),
                            "secondaryContainerLight" to getColor(android.R.color.system_secondary_container_light),
                            "secondaryContainerDark" to getColor(android.R.color.system_secondary_container_dark),
                            "onSecondaryContainerLight" to getColor(android.R.color.system_on_secondary_container_light),
                            "onSecondaryContainerDark" to getColor(android.R.color.system_on_secondary_container_dark),
                        ),
                    )
                }
            }
    }
}

package com.luracs.android.plugin.saf

import androidx.core.content.FileProvider

/**
 * Dedicated [FileProvider] subclass so this plugin's `<provider>` entry does not collide with
 * Tauri's host `androidx.core.content.FileProvider` during Android Manifest Merging.
 */
class LuracsFileProvider : FileProvider()

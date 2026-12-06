package com.aetheros.ui

import com.journeyapps.barcodescanner.CaptureActivity

/**
 * Portrait-locked ZXing QR capture activity so desktop pairing QR scanning opens upright
 * instead of inheriting ZXing's default sensorLandscape manifest orientation.
 */
class PortraitCaptureActivity : CaptureActivity()

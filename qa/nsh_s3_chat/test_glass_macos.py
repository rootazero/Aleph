import unittest

from glass_macos import verified, native_views, key_delays


class GlassEvidence(unittest.TestCase):
    def setUp(self):
        self.report = dict(views=[9, 9], tools=6, changed_pixels=500, under_glass=48,
                           frames=[dict(frame=i, pts_ms=i * 16.67) for i in range(50)],
                           keys=list(range(20)), key_ms=[37.4] * 20, typed=True, resize=True)

    def test_missing_native_evidence(self):
        self.assertFalse(verified({}))
        self.assertTrue(verified(self.report))
        for views in ([0, 0], [9, 18], [9], [1, 1]):
            self.assertFalse(verified(dict(self.report, views=views)))

    def test_count_only_appkit_views(self):
        self.assertEqual(native_views([
            '  9 8064 896.0 NSKVONotifying_NSGlassEffectView ObjC AppKit',
            '  2 1792 896.0 NSGlassEffectView ObjC AppKit',
            '  9 9216 1024.0 _NSCoreHostingView<NSGlassEffectView.RootView> Swift AppKit',
            '  9 5760 640.0 NSGlassEffectView.ContentHolderView Swift AppKit',
        ]), 11)

    def test_slow_first_key_is_not_dropped_or_reused(self):
        self.assertEqual(key_delays([0, 217, 371], [148, 244, 405], 520), [148, 27, 34])
        self.assertEqual(key_delays([0, 217, 371], [244, 405], 520), [27, 34])

    def test_static_or_missing(self):
        for key in ('under_glass', 'changed_pixels', 'tools', 'resize'):
            self.assertFalse(verified(dict(self.report, **{key: 0})))
        self.assertFalse(verified(dict(self.report, key_ms=[])))
        self.assertFalse(verified(dict(self.report, frames=[])))
        self.assertFalse(verified(dict(self.report, typed=False)))
        self.assertFalse(verified(dict(self.report, key_ms=[35] * 19)))
        self.assertFalse(verified(dict(self.report, views=[8, 8])))
        self.assertFalse(verified(dict(self.report, frames=[{}] * 30)))
        self.assertFalse(verified(dict(self.report, dropped=1)))

    def test_repeated_or_skipped_frame(self):
        frames = self.report['frames']
        self.assertFalse(verified(dict(self.report, frames=frames[:5] + frames[6:])))
        self.assertFalse(verified(dict(self.report, frames=frames[:5] + frames[4:])))
        frames[5]['pts_ms'] = frames[4]['pts_ms']
        self.assertFalse(verified(self.report))

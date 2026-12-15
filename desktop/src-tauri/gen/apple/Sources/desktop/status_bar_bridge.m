// The status bar (clock, signal, battery) and the home indicator, hidden by
// the player while a video plays (desktop/src-tauri/src/lib.rs,
// `set_status_bar_hidden`), as video apps do. The web view's view controller
// decides both; it's given the answer here, then asked to look again.

#import <UIKit/UIKit.h>
#import <objc/runtime.h>
#include <stdbool.h>
#include <stdint.h>

static BOOL kotobaBarsHidden = NO;

static BOOL kotoba_prefers_hidden(id self, SEL _cmd) {
    return kotobaBarsHidden;
}

static UIStatusBarAnimation kotoba_bar_animation(id self, SEL _cmd) {
    return UIStatusBarAnimationFade;
}

/// The view controller showing the app (the web view's).
static UIViewController *kotoba_root(void) {
    for (UIScene *scene in UIApplication.sharedApplication.connectedScenes) {
        if (![scene isKindOfClass:UIWindowScene.class]) continue;
        for (UIWindow *window in ((UIWindowScene *)scene).windows) {
            if (window.isKeyWindow && window.rootViewController) return window.rootViewController;
        }
    }
    // Not active yet (just launched): its first window.
    for (UIScene *scene in UIApplication.sharedApplication.connectedScenes) {
        if (![scene isKindOfClass:UIWindowScene.class]) continue;
        for (UIWindow *window in ((UIWindowScene *)scene).windows) {
            if (window.rootViewController) return window.rootViewController;
        }
    }
    return nil;
}

void kotoba_set_status_bar_hidden(bool hidden) {
    dispatch_async(dispatch_get_main_queue(), ^{
        kotobaBarsHidden = hidden;
        UIViewController *root = kotoba_root();
        if (!root) return;
        // Once per class: answer from kotobaBarsHidden (class_replaceMethod
        // adds the method to this class when it only inherits it).
        static NSMutableSet<Class> *patched;
        if (!patched) patched = [NSMutableSet set];
        Class cls = root.class;
        if (![patched containsObject:cls]) {
            [patched addObject:cls];
            class_replaceMethod(cls, @selector(prefersStatusBarHidden), (IMP)kotoba_prefers_hidden, "B@:");
            class_replaceMethod(cls, @selector(prefersHomeIndicatorAutoHidden), (IMP)kotoba_prefers_hidden, "B@:");
            class_replaceMethod(cls, @selector(preferredStatusBarUpdateAnimation), (IMP)kotoba_bar_animation, "q@:");
        }
        [UIView animateWithDuration:0.25 animations:^{
            [root setNeedsStatusBarAppearanceUpdate];
        }];
        [root setNeedsUpdateOfHomeIndicatorAutoHidden];
    });
}

// iPhone orientation (desktop/src-tauri/src/lib.rs, `set_orientation`): the
// app stays upright except in the player, which may turn on its side by
// itself or from its rotate button, like YouTube. iPad turns freely.

static UIInterfaceOrientationMask kotobaOrientations = UIInterfaceOrientationMaskPortrait;

static void kotoba_log(NSString *line) {
    NSString *path = [NSTemporaryDirectory() stringByAppendingPathComponent:@"orientation.log"];
    FILE *file = fopen(path.fileSystemRepresentation, "a");
    if (!file) return;
    fprintf(file, "%s\n", line.UTF8String);
    fclose(file);
}

static UIInterfaceOrientationMask kotoba_app_orientations(id self, SEL _cmd, UIApplication *app, UIWindow *window) {
    kotoba_log([NSString stringWithFormat:@"delegate asked -> %lu", (unsigned long)kotobaOrientations]);
    return kotobaOrientations;
}

static UIInterfaceOrientationMask kotoba_orientations(id self, SEL _cmd) {
    kotoba_log([NSString stringWithFormat:@"vc %s asked -> %lu", class_getName(object_getClass(self)), (unsigned long)kotobaOrientations]);
    return kotobaOrientations;
}

/// mode: 0 upright only (turning back now if needed), 1 free, 2 on its side
/// now, 3 upright now (still free to turn after).
void kotoba_set_orientation(int32_t mode) {
    if (UIDevice.currentDevice.userInterfaceIdiom != UIUserInterfaceIdiomPhone) return;
    dispatch_async(dispatch_get_main_queue(), ^{
        kotobaOrientations = mode == 0 ? UIInterfaceOrientationMaskPortrait : UIInterfaceOrientationMaskAllButUpsideDown;
        UIViewController *root = kotoba_root();
        id delegate = UIApplication.sharedApplication.delegate;
        kotoba_log([NSString stringWithFormat:@"mode=%d root=%s presented=%s delegate=%s", mode,
                root ? class_getName(root.class) : "nil",
                root.presentedViewController ? class_getName(root.presentedViewController.class) : "none",
                delegate ? class_getName([delegate class]) : "nil"]);
        // The app's own answer comes first for iOS (and caps the screens').
        static BOOL delegatePatched = NO;
        if (delegate && !delegatePatched) {
            delegatePatched = YES;
            class_replaceMethod([delegate class], @selector(application:supportedInterfaceOrientationsForWindow:),
                                (IMP)kotoba_app_orientations, "Q@:@@");
        }
        if (!root) return;
        static NSMutableSet<Class> *patched;
        if (!patched) patched = [NSMutableSet set];
        Class cls = root.class;
        if (![patched containsObject:cls]) {
            [patched addObject:cls];
            class_replaceMethod(cls, @selector(supportedInterfaceOrientations), (IMP)kotoba_orientations, "Q@:");
        }
        [root setNeedsUpdateOfSupportedInterfaceOrientations];
        UIInterfaceOrientationMask turn = mode == 2 ? UIInterfaceOrientationMaskLandscape
            : (mode == 0 || mode == 3) ? UIInterfaceOrientationMaskPortrait : 0;
        UIWindowScene *scene = root.view.window.windowScene;
        if (turn && scene) {
            UIWindowSceneGeometryPreferencesIOS *prefs =
                [[UIWindowSceneGeometryPreferencesIOS alloc] initWithInterfaceOrientations:turn];
            [scene requestGeometryUpdateWithPreferences:prefs errorHandler:nil];
        }
    });
}

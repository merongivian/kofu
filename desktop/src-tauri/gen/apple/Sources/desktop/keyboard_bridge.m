// The keyboard for games' text fields (visual novels: a name to type). iOS
// only lets a web page bring up the keyboard during a tap, but a game focuses
// its field a moment after the tap reaches it. While a game is open
// (desktop/src-tauri/src/vn.rs, `set_keyboard_without_tap`), the web view may
// show the keyboard when the page focuses a field anyway, as the Cordova
// keyboard plugin does; everywhere else in the app iOS's rule stays.

#import <UIKit/UIKit.h>
#import <objc/runtime.h>
#include <stdbool.h>

static BOOL kotobaKeyboardWithoutTap = NO;

void kotoba_set_keyboard_without_tap(bool allowed) {
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        // WKContentView decides whether a focused field shows the keyboard
        // from "is the user interacting": say yes while allowed.
        Class content = NSClassFromString(@"WKContentView");
        SEL selector = NSSelectorFromString(@"_elementDidFocus:userIsInteracting:blurPreviousNode:activityStateChanges:userObject:");
        Method method = content ? class_getInstanceMethod(content, selector) : NULL;
        if (!method) return;
        IMP original = method_getImplementation(method);
        IMP replacement = imp_implementationWithBlock(^(id me, void *element, BOOL interacting, BOOL blur, unsigned long long changes, id userObject) {
            ((void (*)(id, SEL, void *, BOOL, BOOL, unsigned long long, id))original)(
                me, selector, element, interacting || kotobaKeyboardWithoutTap, blur, changes, userObject);
        });
        method_setImplementation(method, replacement);
    });
    kotobaKeyboardWithoutTap = allowed;
}

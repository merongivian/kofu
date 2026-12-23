// iOS's own alert with a text field (UIAlertController), for what the web
// view can't ask itself: its window.prompt() does nothing in Tauri's web
// view. Used for Add Deck and Rename (desktop/src-tauri/src/lib.rs,
// `text_prompt`), the field starting with `initial`.
// `done` gets the text typed, or NULL when cancelled.

#import <UIKit/UIKit.h>
#include <stdint.h>

/// The screen on top now (the web view's, or what it presented).
static UIViewController *kotoba_prompt_top(void) {
    UIViewController *top = nil;
    for (UIScene *scene in UIApplication.sharedApplication.connectedScenes) {
        if (![scene isKindOfClass:UIWindowScene.class]) continue;
        for (UIWindow *window in ((UIWindowScene *)scene).windows) {
            if (window.isKeyWindow && window.rootViewController) top = window.rootViewController;
        }
    }
    while (top.presentedViewController) top = top.presentedViewController;
    return top;
}

void kotoba_text_prompt(uint64_t ticket, const char *title, const char *placeholder, const char *initial,
                        const char *ok, void (*done)(uint64_t ticket, const char *text)) {
    NSString *heading = [NSString stringWithUTF8String:title ?: ""];
    NSString *start = [NSString stringWithUTF8String:initial ?: ""];
    NSString *hint = [NSString stringWithUTF8String:placeholder ?: ""];
    NSString *okLabel = [NSString stringWithUTF8String:ok ?: "OK"];
    dispatch_async(dispatch_get_main_queue(), ^{
        UIViewController *top = kotoba_prompt_top();
        if (!top) {
            done(ticket, NULL);
            return;
        }
        UIAlertController *alert = [UIAlertController alertControllerWithTitle:heading
                                                                       message:nil
                                                                preferredStyle:UIAlertControllerStyleAlert];
        __block id observer = nil;
        __weak UIAlertController *weakAlert = alert;
        UIAlertAction *okAction = [UIAlertAction actionWithTitle:okLabel
                                                           style:UIAlertActionStyleDefault
                                                         handler:^(UIAlertAction *action) {
            if (observer) [NSNotificationCenter.defaultCenter removeObserver:observer];
            NSString *text = weakAlert.textFields.firstObject.text ?: @"";
            done(ticket, text.UTF8String);
        }];
        UIAlertAction *cancel = [UIAlertAction actionWithTitle:@"Cancel"
                                                         style:UIAlertActionStyleCancel
                                                       handler:^(UIAlertAction *action) {
            if (observer) [NSNotificationCenter.defaultCenter removeObserver:observer];
            done(ticket, NULL);
        }];
        [alert addTextFieldWithConfigurationHandler:^(UITextField *field) {
            field.placeholder = hint;
            field.text = start;
            field.clearButtonMode = UITextFieldViewModeWhileEditing;
            field.autocapitalizationType = UITextAutocapitalizationTypeSentences;
            field.returnKeyType = UIReturnKeyDone;
            // OK only once something is typed.
            observer = [NSNotificationCenter.defaultCenter
                addObserverForName:UITextFieldTextDidChangeNotification
                            object:field
                             queue:NSOperationQueue.mainQueue
                        usingBlock:^(NSNotification *note) {
                okAction.enabled = [field.text stringByTrimmingCharactersInSet:
                                        NSCharacterSet.whitespaceAndNewlineCharacterSet].length > 0;
            }];
        }];
        okAction.enabled = [start stringByTrimmingCharactersInSet:
                                NSCharacterSet.whitespaceAndNewlineCharacterSet].length > 0;
        [alert addAction:cancel];
        [alert addAction:okAction];
        alert.preferredAction = okAction;
        [top presentViewController:alert animated:YES completion:nil];
    });
}

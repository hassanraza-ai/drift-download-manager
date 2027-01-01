// Called from the AppKit event loop only. The desktop owns no signing keys
// or feed overrides. Sparkle reads the signed application's Info.plist.
#import <AppKit/AppKit.h>
#import <Sparkle/Sparkle.h>

int drift_sparkle(int manual) {
    if (![NSThread isMainThread]) return -1;
    @autoreleasepool {
        static SPUStandardUpdaterController *controller;
        if (!controller) {
            NSDictionary *info = NSBundle.mainBundle.infoDictionary;
            if (!info[@"SUPublicEDKey"] || !info[@"SUFeedURL"] ||
                ![info[@"SURequireSignedFeed"] boolValue] ||
                ![info[@"SURequireFeedBundleIdentifier"] boolValue]) return -1;
            controller = [[SPUStandardUpdaterController alloc]
                initWithStartingUpdater:NO updaterDelegate:nil userDriverDelegate:nil];
            NSError *error = nil;
            if (![controller.updater startUpdater:&error]) {
                controller = nil;
                return -1;
            }
        }
        if (manual) {
            if (!controller.updater.canCheckForUpdates) return 0;
            [controller checkForUpdates:nil];
        }
        return 1;
    }
}

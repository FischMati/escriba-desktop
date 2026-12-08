import { useId } from 'react'
import { t } from '../../../shared/i18n'
import type { MeetingReminders } from '../../../shared/preCall'
import type { CalendarStatus } from '../../../shared/types'
import { ChevronDown } from './Icons'

export function MeetingReminderSetting({ value, disabled, calendar, onChange, onConnect }: {
  value: MeetingReminders
  disabled?: boolean
  calendar?: CalendarStatus
  onChange(value: MeetingReminders): void
  onConnect(): void
}) {
  const id = useId()
  const calendarOn = globalThis.window?.yogurt?.capabilities?.calendar !== false
  const effective: MeetingReminders = !calendarOn && value === 'before-calendar' ? 'on-call' : value
  const before = calendarOn && effective === 'before-calendar'
  return <div className="settings-row meeting-reminder-setting">
    <div className="settings-row-copy">
      <label htmlFor={id} className="settings-label">{t('Meeting reminders')}</label>
      <p id={`${id}-description`} className="settings-description">{effective === 'off' ? t('Start and finish recordings yourself.')
        : before ? t('Reminds you 3 minutes before, joins with one click and records automatically when the call starts.') : t('Asks you to record when a call starts.')}</p>
    </div>
    <span className="settings-select-wrap">
      <select id={id} data-testid="detect-meetings" aria-describedby={`${id}-description`} value={effective} disabled={disabled}
        onChange={event => onChange(event.target.value as MeetingReminders)} className="settings-select">
        <option value="off">{t('Off')}</option>
        <option value="on-call">{t('When a call starts')}</option>
        {calendarOn && <option value="before-calendar">{t('Remind, join and record')}</option>}
      </select><ChevronDown size={14} aria-hidden="true" />
    </span>
    {before && calendar && calendar !== 'granted' && <div className="meeting-reminder-calendar">
      <p className="settings-description">{calendar === 'denied' ? t('Calendar access is off') : calendar === 'error' ? t("Can't read {calendar}", { calendar: t('Calendar') }) : t('Connect a calendar to get advance reminders.')}</p>
      <button className="workspace-button" onClick={onConnect}>{t('Connect calendar')}</button>
    </div>}
  </div>
}
